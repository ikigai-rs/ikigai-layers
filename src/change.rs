//! Checked configuration writes and recovery (ledger #4308).
//!
//! The private `.change/files` directory doubles as the stage. Publishing `manifest`
//! commits the decision to install its files. Before that point a crash discards the
//! stage, after it a crash leaves enough information to finish, even after the last rename.
//! Only the host's configuration inputs and the derived pair belong here.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::at_rest::private_file;
use crate::config::{self, ConfigError};
use crate::host::{check_config, Host};
use crate::name::is_plain_file_name;

type Result<T> = std::result::Result<T, ConfigError>;

/// The stored configuration after an accepted change.
#[derive(Debug)]
pub struct Applied {
    /// The new value of `urn:layers:revision`.
    pub revision: String,
    /// This write changed a layer or document. Restart the door to serve it.
    pub restart_needed: bool,
}

pub(crate) struct Snapshot {
    revision: String,
    files: BTreeMap<String, [u8; 32]>,
}

impl Snapshot {
    pub(crate) fn read(dir: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        let revision = config::revision_with(dir, |name, bytes| {
            files.insert(name.to_owned(), Sha256::digest(bytes).into());
        })?;
        Ok(Self { revision, files })
    }

    pub(crate) fn check(&self, dir: &Path) -> Result<()> {
        let disk = Self::read(dir)?;
        if disk.revision != self.revision {
            let changed: BTreeSet<_> = self
                .files
                .keys()
                .chain(disk.files.keys())
                .filter(|name| self.files.get(*name) != disk.files.get(*name))
                .map(String::as_str)
                .collect();
            return Err(ConfigError(format!(
                "configuration files changed on disk: {}. Reload the host or undo the edits before writing",
                changed.into_iter().collect::<Vec<_>>().join(", ")
            )));
        }
        Ok(())
    }
}

trait At<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|e| ConfigError(format!("{}: {e}", path.display())))
    }
}

// Lock the stable directory inode, never a file we are about to replace. Opening a
// read-only configuration leaves no lock file behind.
#[cfg(unix)]
pub(crate) fn lock(dir: &Path) -> Result<File> {
    let file = File::open(dir).at(dir)?;
    file.try_lock()
        .map_err(|e| ConfigError(format!("cannot lock configuration {}: {e}", dir.display())))?;
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn lock(dir: &Path) -> Result<File> {
    let path = dir.join(".configuration.lock");
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .at(&path)?;
    file.try_lock()
        .map_err(|e| ConfigError(format!("cannot lock configuration {}: {e}", dir.display())))?;
    Ok(file)
}

// Never descend through a link, including a dangling one. Check the journal before
// either replay or cleanup. Unrelated directories (state, trust, etc.) are not inputs.
fn check_links(dir: &Path, root: bool) -> Result<()> {
    for entry in fs::read_dir(dir).at(dir)? {
        let entry = entry.at(dir)?;
        let path = entry.path();
        let kind = entry.file_type().at(&path)?;
        if kind.is_symlink() {
            return Err(ConfigError(format!(
                "{} is a symbolic link. Use a regular configuration file or directory",
                path.display()
            )));
        }
        if kind.is_dir()
            && (!root
                || matches!(
                    entry.file_name().to_str(),
                    Some("layers" | "collabs" | ".change")
                ))
        {
            check_links(&path, false)?;
        }
    }
    Ok(())
}

fn writable(name: &str) -> bool {
    match name.split_once('/') {
        None => matches!(name, "participants.ttl" | "enrollment.toml"),
        Some(("collabs", file)) => is_plain_file_name(file) && file.ends_with(".toml"),
        Some(("layers", file)) => is_plain_file_name(file),
        _ => false,
    }
}

impl Host {
    /// Store one batch of complete UTF-8 files, each named relative to the configuration
    /// directory. The caller supplies the revision it read and authorizes the operation.
    /// Definitions and their documents, manifests, participants and enrollment are writable.
    /// Grants and clients are always derived. This does not rebind the door.
    ///
    /// # Errors
    /// A stale revision, a hand edit or a failed check leaves the configuration untouched.
    /// On an I/O failure after manifest publication, reopen the host to finish the change.
    pub async fn apply_change(&self, expected: &str, writes: &[(&str, &str)]) -> Result<Applied> {
        let mut snapshot = self.configuration.lock().await;
        let dir = self.config_dir();
        let _lock = lock(dir)?;
        check_links(dir, true)?;
        snapshot.check(dir)?;
        if expected != snapshot.revision {
            return Err(ConfigError(format!(
                "if={expected} is stale. The current revision is {}. Read the configuration again before writing",
                snapshot.revision
            )));
        }
        let mut names = BTreeSet::new();
        for &(name, _) in writes {
            if !writable(name) || !names.insert(name) {
                return Err(ConfigError(format!("give each writable configuration file once: `{name}` is not writable or was repeated")));
            }
        }
        // A file the revision did not cover cannot safely be overwritten.
        for &name in &names {
            let path = dir.join(name);
            if !snapshot.files.contains_key(name) && path.try_exists().at(&path)? {
                return Err(ConfigError(format!("`{name}` already exists outside the configuration revision. Choose another name")));
            }
        }
        let mut journal = Journal::new(dir)?;
        let stage = journal.path.join("files");
        for (name, digest) in &snapshot.files {
            if !names.contains(name.as_str()) {
                let path = dir.join(name);
                let bytes = fs::read(&path).at(&path)?;
                if &<[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                    return Err(ConfigError(format!("`{name}` changed while staging. Reload the host or undo the edit before writing")));
                }
                put(&stage.join(name), &bytes)?;
            }
        }
        for &(name, text) in writes {
            put(&stage.join(name), text.as_bytes())?;
        }
        let config = config::Config::load(&stage)?;
        check_config(&config, dir).await?;
        for (name, layer) in &config.layers {
            if let Some(old) = self.layer(name) {
                let def = &old.def;
                if layer.model != def.model
                    || layer.is_feed() != def.is_feed()
                    || layer.lobby != def.lobby
                    || layer.join != def.join
                {
                    return Err(ConfigError(format!("layer `{name}` cannot change its model, feed, lobby or join role. Create a new layer")));
                }
            }
        }
        let enrollment = crate::grants::derive_loaded(&config)?;
        let next = Snapshot::read(&stage)?;
        let mut changed = Vec::new();
        for name in names {
            if !next.files.contains_key(name) {
                return Err(ConfigError(format!(
                    "`{name}` is not a document named by a layer"
                )));
            }
            if snapshot.files.get(name) != next.files.get(name) {
                changed.push(name);
            }
        }
        let restart_needed = changed.iter().any(|name| name.starts_with("layers/"));
        put(
            &stage.join("grants.json"),
            enrollment.grants_json().as_bytes(),
        )?;
        put(
            &stage.join("clients.json"),
            enrollment.clients_json().as_bytes(),
        )?;
        changed.extend(["grants.json", "clients.json"]);
        check_links(dir, true)?;
        snapshot.check(dir)?;
        journal.publish(dir, &changed)?;
        replay(dir, &journal.path)?;
        *snapshot = next;
        Ok(Applied {
            revision: snapshot.revision.clone(),
            restart_needed,
        })
    }
}

fn put(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().expect("a staged file");
    fs::create_dir_all(parent).at(parent)?;
    let mut file = private_file()
        .create_new(true)
        .write(true)
        .open(path)
        .at(path)?;
    file.write_all(bytes).at(path)?;
    file.sync_all().at(path)
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path).and_then(|f| f.sync_all()).at(path)?;
    Ok(())
}

struct Journal {
    path: PathBuf,
    published: bool,
}

impl Drop for Journal {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

// Relative to files/ and the configuration root, respectively. The digest distinguishes
// a completed rename from a missing or damaged payload.
type Manifest = Vec<(String, [u8; 32])>;

impl Journal {
    fn new(dir: &Path) -> Result<Self> {
        let path = dir.join(".change");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path).at(&path)?;
        Ok(Self {
            path,
            published: false,
        })
    }

    fn publish(&mut self, dir: &Path, names: &[&str]) -> Result<()> {
        let files = self.path.join("files");
        let mut manifest = Manifest::new();
        for &name in names {
            let from = files.join(name);
            let to = dir.join(name);
            let bytes = fs::read(&from).at(&from)?;
            if to.try_exists().at(&to)? {
                let meta = fs::symlink_metadata(&to).at(&to)?;
                if !meta.is_file() {
                    return Err(ConfigError(format!(
                        "{} is not a regular file",
                        to.display()
                    )));
                }
                let file = File::open(&from).at(&from)?;
                file.set_permissions(meta.permissions()).at(&from)?;
                file.sync_all().at(&from)?;
            }
            manifest.push((name.to_string(), Sha256::digest(bytes).into()));
            sync_dir(from.parent().expect("staged file"))?;
        }
        sync_dir(&files)?;
        let tmp = self.path.join("manifest.tmp");
        put(
            &tmp,
            &serde_json::to_vec(&manifest).expect("file names and digests"),
        )?;
        sync_dir(dir)?;
        fs::rename(&tmp, self.path.join("manifest")).at(&tmp)?;
        self.published = true;
        sync_dir(&self.path)
    }
}

pub(crate) fn recover(dir: &Path) -> Result<()> {
    check_links(dir, true)?;
    let journal = dir.join(".change");
    if journal.try_exists().at(&journal)? {
        if journal.join("manifest").try_exists().at(&journal)? {
            replay(dir, &journal)?;
        } else {
            fs::remove_dir_all(&journal).at(&journal)?;
        }
    }
    Ok(())
}

fn replay(dir: &Path, journal: &Path) -> Result<()> {
    let path = journal.join("manifest");
    let manifest: Manifest = serde_json::from_slice(&fs::read(&path).at(&path)?)
        .map_err(|e| ConfigError(format!("cannot read {}: {e}", path.display())))?;
    let mut pending = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, digest) in &manifest {
        if !(writable(name) || matches!(name.as_str(), "grants.json" | "clients.json"))
            || !seen.insert(name)
        {
            return Err(ConfigError(format!(
                "invalid configuration rename for `{name}` in {}",
                path.display()
            )));
        }
        let from = journal.join("files").join(name);
        let to = dir.join(name);
        let staged = from.try_exists().at(&from)?;
        let file = if staged { &from } else { &to };
        if &<[u8; 32]>::from(Sha256::digest(fs::read(file).at(file)?)) != digest {
            return Err(ConfigError(format!(
                "{} does not match the change manifest",
                file.display()
            )));
        }
        if staged {
            pending.push((from, to));
        }
    }
    for (from, to) in pending {
        let parent = to.parent().expect("configuration file");
        fs::create_dir_all(parent).at(parent)?;
        fs::rename(&from, &to).at(&to)?;
        sync_dir(parent)?;
    }
    sync_dir(dir)?;
    fs::remove_file(&path).at(&path)?;
    fs::remove_dir_all(journal).at(journal)?;
    sync_dir(dir)
}
