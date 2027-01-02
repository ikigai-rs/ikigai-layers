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

/// What a checked change did, or would do ([`Host::change`]).
#[derive(Debug)]
pub struct Outcome {
    /// The revision after the change: the current one when nothing was written.
    pub revision: String,
    /// The change touched a layer or document. Restart the door to serve it.
    pub restart_needed: bool,
    /// The files the change gave new contents, relative to the configuration directory.
    /// Empty: the change would change nothing, and nothing was written.
    pub changed: Vec<String>,
    /// Grant name → scopes, derived from the configuration on disk before the change. Not
    /// read from `grants.json`, which a hand edit or damage may have left different.
    pub grants_before: BTreeMap<String, Vec<String>>,
    /// Grant name → scopes, derived from the staged configuration: what `grants.json` holds
    /// once the change is written.
    pub grants_after: BTreeMap<String, Vec<String>>,
    /// Whether anything was written: false for a check, or a change that changes nothing.
    pub written: bool,
}

/// What kind of refusal a change met, given where it is raised, never read from its sentence
/// (ledger #4309).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// The revision the caller named is not the current one. Read it again.
    Stale,
    /// Another writer holds the configuration. Trying again is safe.
    Busy,
    /// The check refused what the caller gave: the host's open would refuse it too.
    Refused,
    /// The host could not do it: its files, links, permissions or journal. The caller's
    /// request is not at fault.
    Host,
}

/// A refused [`Host::change`]: the host's own sentence, and its [`ChangeKind`].
#[derive(Debug)]
pub struct ChangeError {
    /// Where the refusal was raised.
    pub kind: ChangeKind,
    /// The host's sentence.
    pub message: String,
}

impl std::fmt::Display for ChangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        ConfigError(self.message.clone()).fmt(f)
    }
}

impl std::error::Error for ChangeError {}

impl From<ChangeError> for ConfigError {
    fn from(e: ChangeError) -> Self {
        ConfigError(e.message)
    }
}

trait Kinded<T> {
    fn kind(self, kind: ChangeKind) -> std::result::Result<T, ChangeError>;
}

impl<T> Kinded<T> for Result<T> {
    fn kind(self, kind: ChangeKind) -> std::result::Result<T, ChangeError> {
        self.map_err(|e| ChangeError { kind, message: e.0 })
    }
}

fn refused<T>(kind: ChangeKind, message: String) -> std::result::Result<T, ChangeError> {
    Err(ChangeError { kind, message })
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
        self.map_err(|e| {
            let parts: Vec<_> = path.components().collect();
            if let Some(index) = parts.iter().position(|part| part.as_os_str() == ".change") {
                let name: PathBuf = parts.iter().skip(index + 2).collect();
                if parts
                    .get(index + 1)
                    .is_some_and(|part| part.as_os_str() == "files")
                    && !name.as_os_str().is_empty()
                {
                    ConfigError(format!(
                        "cannot prepare `{}` for the configuration change: {e}",
                        name.display()
                    ))
                } else {
                    ConfigError(format!("cannot prepare the configuration change: {e}"))
                }
            } else {
                ConfigError(format!("{}: {e}", path.display()))
            }
        })
    }
}

// Lock the stable directory inode, never a file we are about to replace.
#[cfg(unix)]
fn acquire(dir: &Path, shared: bool) -> std::result::Result<File, ChangeError> {
    let file = File::open(dir).at(dir).kind(ChangeKind::Host)?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match result {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return refused(
                    ChangeKind::Busy,
                    "another program is writing the configuration. Trying again is safe".into(),
                )
            }
            Err(e) => {
                return refused(
                    ChangeKind::Host,
                    format!("cannot lock configuration {}: {e}", dir.display()),
                )
            }
        }
    }
}

#[cfg(not(unix))]
fn acquire(dir: &Path, shared: bool) -> std::result::Result<File, ChangeError> {
    let path = dir.join(".configuration.lock");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const DELETE: u32 = 0x0001_0000;
        const SHARE_ALL: u32 = 0x0000_0007;
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        // Only a file this process created is marked for deletion. A preexisting
        // administrator file must never be removed by opening the host.
        loop {
            let mut create = private_file();
            create
                .read(true)
                .write(true)
                .create_new(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                .share_mode(SHARE_ALL)
                .custom_flags(DELETE_ON_CLOSE);
            match create.open(&path) {
                Ok(file) => break file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let mut existing = private_file();
                    existing.read(true).write(true).share_mode(SHARE_ALL);
                    match existing.open(&path) {
                        Ok(file) => break file,
                        Err(e)
                            if e.kind() == io::ErrorKind::NotFound
                                && std::time::Instant::now() < until =>
                        {
                            continue
                        }
                        Err(e) => {
                            return refused(
                                ChangeKind::Host,
                                format!("cannot open configuration lock: {e}"),
                            )
                        }
                    }
                }
                Err(e) => {
                    return refused(
                        ChangeKind::Host,
                        format!("cannot open configuration lock: {e}"),
                    )
                }
            }
        }
    };
    #[cfg(not(windows))]
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .at(&path)
        .kind(ChangeKind::Host)?;
    loop {
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match result {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return refused(
                    ChangeKind::Busy,
                    "another program is writing the configuration. Trying again is safe".into(),
                )
            }
            Err(e) => {
                return refused(
                    ChangeKind::Host,
                    format!("cannot lock configuration {}: {e}", dir.display()),
                )
            }
        }
    }
}

pub(crate) fn lock(dir: &Path) -> Result<File> {
    Ok(acquire(dir, false)?)
}
pub(crate) fn lock_shared(dir: &Path) -> Result<File> {
    Ok(acquire(dir, true)?)
}

/// Serialize configuration writers and finish any published change before writing.
/// The returned guard must be held through the write.
///
/// # Errors
/// Refuses if another writer does not finish promptly or recovery cannot proceed.
pub fn lock_for_write(dir: &Path) -> Result<File> {
    let guard = lock(dir)?;
    recover(dir)?;
    Ok(guard)
}

// Only the journal is private to this protocol. Existing configuration can contain links.
fn check_journal_links(path: &Path, journal: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(ConfigError(format!(
                "cannot inspect the pending configuration change: {e}"
            )))
        }
    };
    if meta.file_type().is_symlink() {
        let target = path
            .strip_prefix(journal.join("files"))
            .ok()
            .filter(|name| !name.as_os_str().is_empty());
        return Err(ConfigError(match target {
            Some(name) => format!("the pending change for `{}` contains a symbolic link. Remove the change before trying again", name.display()),
            None => "the pending configuration change contains a symbolic link. Remove the change before trying again".into(),
        }));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).at(path)? {
            check_journal_links(&entry.at(path)?.path(), journal)?;
        }
    }
    Ok(())
}

fn check_target(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(name);
    // The configuration directory itself may be reached through a link: a rename inside it
    // replaces nothing but the target.
    let parent = path.parent().filter(|parent| *parent != dir);
    for (component, target) in parent
        .map(|parent| (parent, false))
        .into_iter()
        .chain([(path.as_path(), true)])
    {
        match fs::symlink_metadata(component) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let reason = if target {
                    "a rename would replace the link; use a regular file"
                } else {
                    "a write would go through a linked directory; use a regular directory"
                };
                return Err(ConfigError(format!(
                    "`{name}` is a symbolic link or is in a linked directory: {reason}"
                )));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(ConfigError(format!("cannot inspect `{name}`: {e}"))),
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
    /// Grants and clients are always derived. This does not rebind the door. Deleting a
    /// configuration file is not supported. A hand edit between the final check and the
    /// renames is lost; stop other editors while a runtime write is in progress.
    ///
    /// # Errors
    /// A stale revision, a hand edit or a failed check leaves the configuration untouched.
    /// On an I/O failure after manifest publication, reopen the host to finish the change.
    pub async fn apply_change(&self, expected: &str, writes: &[(&str, &str)]) -> Result<Applied> {
        let outcome = self
            .change(expected, writes, false)
            .await
            .map_err(ConfigError::from)?;
        Ok(Applied {
            revision: outcome.revision,
            restart_needed: outcome.restart_needed,
        })
    }

    /// [`Host::apply_change`], reporting what changed (ledger #4309). With `check_only`, runs
    /// every step up to the writing, the same code path, and writes nothing. A change that
    /// changes no file writes nothing either, the derived pair included.
    ///
    /// # Errors
    /// As [`Host::apply_change`], each refusal with the [`ChangeKind`] of where it was raised.
    pub async fn change(
        &self,
        expected: &str,
        writes: &[(&str, &str)],
        check_only: bool,
    ) -> std::result::Result<Outcome, ChangeError> {
        use ChangeKind::{Host as Own, Refused, Stale};
        let mut snapshot = self.configuration.lock().await;
        let dir = self.config_dir();
        let _lock = acquire(dir, false)?;
        recover(dir).kind(Own)?;
        let mut names = BTreeSet::new();
        for &(name, _) in writes {
            if !writable(name) || !names.insert(name) {
                return refused(Refused, format!("give each writable configuration file once: `{name}` is not writable or was repeated"));
            }
        }
        for &name in names.iter().chain(["grants.json", "clients.json"].iter()) {
            check_target(dir, name).kind(Own)?;
        }
        snapshot.check(dir).kind(Own)?;
        if expected != snapshot.revision {
            return refused(
                Stale,
                format!(
                    "if={expected} is stale. The current revision is {}. Read the configuration again before writing",
                    snapshot.revision
                ),
            );
        }
        // A file the revision did not cover cannot safely be overwritten.
        for &name in &names {
            let path = dir.join(name);
            if !snapshot.files.contains_key(name) && path.try_exists().at(&path).kind(Own)? {
                return refused(Refused, format!("`{name}` already exists outside the configuration revision. Choose another name"));
            }
        }
        let mut journal = Journal::new(dir).kind(Own)?;
        let stage = journal.path.join("files");
        for (name, digest) in &snapshot.files {
            if !names.contains(name.as_str()) {
                let path = dir.join(name);
                let bytes = fs::read(&path).at(&path).kind(Own)?;
                if &<[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                    return refused(Own, format!("`{name}` changed while staging. Reload the host or undo the edit before writing"));
                }
                put(&stage.join(name), &bytes).kind(Own)?;
            }
        }
        for &(name, text) in writes {
            put(&stage.join(name), text.as_bytes()).kind(Own)?;
        }
        let stage_error = |e: ConfigError| {
            let missing = e.0.contains("No such file or directory") || e.0.contains("os error 2");
            let mut message =
                e.0.replace(&stage.to_string_lossy().to_string(), &dir.to_string_lossy());
            if missing {
                message.push_str(
                    ". A document outside the current revision must be included in the same batch",
                );
            }
            ConfigError(message)
        };
        let at_home = |e: &ConfigError| {
            e.0.replace(&stage.to_string_lossy().to_string(), &dir.to_string_lossy())
        };
        let grants_before = config::Config::load(dir)
            .and_then(|current| crate::grants::derive_loaded(&current))
            .map(|enrollment| enrollment.grants)
            .unwrap_or_default();
        let config = config::Config::load(&stage)
            .map_err(stage_error)
            .kind(Refused)?;
        {
            let committed = self.committed_layers.read().expect("committed layers lock");
            for (name, layer) in &config.layers {
                if let Some(def) = committed.get(name) {
                    if layer.model != def.model
                        || layer.is_feed() != def.is_feed()
                        || layer.lobby != def.lobby
                        || layer.join != def.join
                    {
                        return refused(Refused, format!("layer `{name}` cannot change its model, feed, lobby or join role. Create a new layer"));
                    }
                }
            }
        }
        if let Err(e) = check_config(&config, dir).await {
            // The check also reads the host's own key files, which no write names. What the
            // configuration is refused for already, without this write, is the host's.
            let already = match config::Config::load(dir) {
                Ok(current) => check_config(&current, dir).await.err(),
                Err(_) => None,
            };
            return match already {
                Some(now) if now.0 == at_home(&e) => refused(Own, now.0),
                _ => Err(stage_error(e)).kind(Refused),
            };
        }
        let enrollment = crate::grants::derive_loaded(&config)
            .map_err(stage_error)
            .kind(Refused)?;
        let next = Snapshot::read(&stage).map_err(stage_error).kind(Refused)?;
        let mut changed = Vec::new();
        for name in names {
            if !next.files.contains_key(name) {
                return refused(
                    Refused,
                    format!("`{name}` is not a document named by a layer"),
                );
            }
            if snapshot.files.get(name) != next.files.get(name) {
                changed.push(name);
            }
        }
        let restart_needed = changed.iter().any(|name| name.starts_with("layers/"));
        // Validated before publishing; derived again after recovery.
        let grants_after = enrollment.grants;
        if check_only || changed.is_empty() {
            return Ok(Outcome {
                revision: snapshot.revision.clone(),
                restart_needed: restart_needed && !changed.is_empty(),
                changed: changed.into_iter().map(String::from).collect(),
                grants_before,
                grants_after,
                written: false,
            });
        }
        for &name in &changed {
            check_target(dir, name).kind(Own)?;
        }
        snapshot.check(dir).kind(Own)?;
        for name in changed
            .iter()
            .copied()
            .chain(["grants.json", "clients.json"])
        {
            probe_parent(dir, name, &mut journal).kind(Own)?;
        }
        journal.publish(dir, &snapshot, &changed).kind(Own)?;
        if let Err(error) = replay(dir, &journal.path, true) {
            if !journal.path.exists() {
                journal.published = false;
            }
            return Err(error).kind(Own);
        }
        *self
            .committed_layers
            .write()
            .expect("committed layers lock") = config.layers;
        *snapshot = next;
        Ok(Outcome {
            revision: snapshot.revision.clone(),
            restart_needed,
            changed: changed.into_iter().map(String::from).collect(),
            grants_before,
            grants_after,
            written: true,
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

#[cfg(test)]
thread_local! {
    static SYNC_EVENTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(test)]
    SYNC_EVENTS.with(|events| events.borrow_mut().push(format!("sync:{}", path.display())));
    #[cfg(unix)]
    File::open(path).and_then(|f| f.sync_all()).at(path)?;
    Ok(())
}

struct Journal {
    path: PathBuf,
    published: bool,
    created_dirs: Vec<PathBuf>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
            for dir in self.created_dirs.iter().rev() {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Manifest {
    revision: String,
    files: Vec<ManifestFile>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ManifestFile {
    name: String,
    old: Option<[u8; 32]>,
    new: [u8; 32],
}

fn probe_parent(dir: &Path, name: &str, journal: &mut Journal) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = dir
        .join(name)
        .parent()
        .expect("target parent")
        .to_path_buf();
    match fs::create_dir(&parent) {
        Ok(()) => journal.created_dirs.push(parent.clone()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => {
            return Err(ConfigError(format!(
                "cannot prepare directory for `{name}`: {e}"
            )))
        }
    }
    let probe = parent.join(format!(
        ".layers-write-probe-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = private_file()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| {
            ConfigError(format!(
                "cannot write the directory for `{name}`: {e}. Nothing was written"
            ))
        })?;
    drop(file);
    fs::remove_file(&probe)
        .map_err(|e| ConfigError(format!("cannot remove the write check for `{name}`: {e}")))?;
    Ok(())
}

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
            created_dirs: Vec::new(),
        })
    }

    fn publish(&mut self, dir: &Path, snapshot: &Snapshot, names: &[&str]) -> Result<()> {
        let files = self.path.join("files");
        let mut manifest = Manifest {
            revision: snapshot.revision.clone(),
            files: Vec::new(),
        };
        for &name in names {
            let from = files.join(name);
            let to = dir.join(name);
            let bytes = fs::read(&from).at(&from)?;
            if to.try_exists().at(&to)? && !matches!(name, "grants.json" | "clients.json") {
                let meta = fs::symlink_metadata(&to).at(&to)?;
                if !meta.is_file() {
                    return Err(ConfigError(format!(
                        "{} is not a regular file",
                        to.display()
                    )));
                }
                let file = fs::OpenOptions::new().write(true).open(&from).at(&from)?;
                file.set_permissions(meta.permissions()).at(&from)?;
                file.sync_all().at(&from)?;
            }
            manifest.files.push(ManifestFile {
                name: name.to_string(),
                old: snapshot.files.get(name).copied(),
                new: Sha256::digest(bytes).into(),
            });
            sync_dir(from.parent().expect("staged file"))?;
        }
        sync_dir(&files)?;
        let tmp = self.path.join("manifest.tmp");
        put(
            &tmp,
            &serde_json::to_vec(&manifest).expect("file names and digests"),
        )?;
        sync_dir(&self.path)?;
        sync_dir(dir)?;
        #[cfg(test)]
        SYNC_EVENTS.with(|events| events.borrow_mut().push("publish".into()));
        fs::rename(&tmp, self.path.join("manifest")).at(&tmp)?;
        self.published = true;
        sync_dir(&self.path).map_err(committed_error)
    }
}

pub(crate) fn recover(dir: &Path) -> Result<()> {
    let journal = dir.join(".change");
    check_journal_links(&journal, &journal)?;
    if journal.try_exists().at(&journal)? {
        if journal.join("manifest").try_exists().at(&journal)? {
            replay(dir, &journal, false)?;
        } else {
            fs::remove_dir_all(&journal).at(&journal)?;
        }
    }
    Ok(())
}

fn committed_error(error: ConfigError) -> ConfigError {
    ConfigError(format!(
        "{error}. The change is committed; reopening the host finishes it"
    ))
}

fn replay(dir: &Path, journal: &Path, rollback_first: bool) -> Result<()> {
    let path = journal.join("manifest");
    let unreadable = |e: &dyn std::fmt::Display| {
        ConfigError(format!("cannot read the pending configuration change: {e}. To keep the files now in place, remove .change and reopen"))
    };
    let bytes = fs::read(&path).map_err(|e| unreadable(&e))?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| unreadable(&e))?;
    for name in ["grants.json", "clients.json"] {
        check_target(dir, name)?;
    }
    let mut pending = Vec::new();
    let mut seen = BTreeSet::new();
    let mut differences = Vec::new();
    let mut damaged = Vec::new();
    let mut installed = 0;
    for item in &manifest.files {
        let name = &item.name;
        if !writable(name) || !seen.insert(name) {
            return Err(ConfigError(format!(
                "invalid configuration rename for `{name}` in the pending change"
            )));
        }
        check_target(dir, name)?;
        let from = journal.join("files").join(name);
        let to = dir.join(name);
        let current = match fs::read(&to) {
            Ok(bytes) => Some(<[u8; 32]>::from(Sha256::digest(bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(ConfigError(format!("cannot read `{name}`: {e}"))),
        };
        if current == Some(item.new) {
            installed += 1;
        } else if current == item.old {
            match fs::read(&from) {
                Ok(bytes) if <[u8; 32]>::from(Sha256::digest(&bytes)) == item.new => {
                    pending.push((name, from, to))
                }
                _ => damaged.push(name.as_str()),
            }
        } else {
            differences.push(name.as_str());
        }
    }
    if !differences.is_empty() {
        return Err(ConfigError(format!("configuration files differ from the pending change: {}. To keep the edits, remove .change; to keep the change, put the files back to their previous or new contents and reopen", differences.join(", "))));
    }
    if !damaged.is_empty() {
        return Err(ConfigError(format!(
            "the pending change's copies of {} are missing or damaged. To keep the files now in place, remove .change and reopen",
            damaged.join(", ")
        )));
    }
    for (name, from, to) in pending {
        let parent = to.parent().expect("configuration file");
        if let Err(e) = fs::rename(&from, &to) {
            if rollback_first && installed == 0 {
                fs::remove_dir_all(journal).map_err(|cleanup| ConfigError(format!("cannot install `{name}`: {e}; cannot withdraw the pending change: {cleanup}")))?;
                return Err(ConfigError(format!(
                    "cannot install `{name}`: {e}. Nothing was written"
                )));
            }
            return Err(ConfigError(format!("cannot install `{name}`: {e}. The change is committed; reopening the host finishes it")));
        }
        installed += 1;
        sync_dir(parent).map_err(committed_error)?;
    }
    let (_, enrollment) = crate::grants::derive(dir).map_err(committed_error)?;
    enrollment.write(dir).map_err(|e| {
        ConfigError(format!(
            "the change is committed; reopening the host finishes it: {e}"
        ))
    })?;
    for name in ["grants.json", "clients.json"] {
        let path = dir.join(name);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .at(&path)
            .and_then(|file| file.sync_all().at(&path))
            .map_err(committed_error)?;
    }
    sync_dir(dir).map_err(committed_error)?;
    fs::remove_file(&path).map_err(|e| {
        ConfigError(format!(
            "the change is committed; reopening the host finishes it: {e}"
        ))
    })?;
    fs::remove_dir_all(journal).map_err(|e| {
        ConfigError(format!(
            "cannot remove the completed configuration change: {e}"
        ))
    })?;
    sync_dir(dir)
}

#[cfg(all(test, unix))]
mod journal_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn journal_is_private_from_its_creation() {
        let root = std::env::temp_dir().join(format!("layers-journal-mode-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let journal = Journal::new(&root).unwrap();
        assert_eq!(
            fs::metadata(&journal.path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        drop(journal);
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn a_first_rename_failure_withdraws_the_change_but_a_partial_one_stays() {
        for installed in [false, true] {
            let root = std::env::temp_dir().join(format!(
                "layers-rename-failure-{}-{installed}",
                std::process::id()
            ));
            fs::create_dir_all(root.join("collabs")).unwrap();
            let journal = root.join(".change");
            fs::create_dir_all(journal.join("files/collabs")).unwrap();
            let digest: [u8; 32] = Sha256::digest(b"new").into();
            let mut files = Vec::new();
            if installed {
                fs::write(root.join("collabs/first.toml"), b"new").unwrap();
                files.push(ManifestFile {
                    name: "collabs/first.toml".into(),
                    old: None,
                    new: digest,
                });
            }
            fs::write(journal.join("files/collabs/second.toml"), b"new").unwrap();
            files.push(ManifestFile {
                name: "collabs/second.toml".into(),
                old: None,
                new: digest,
            });
            fs::write(
                journal.join("manifest"),
                serde_json::to_vec(&Manifest {
                    revision: "base".into(),
                    files,
                })
                .unwrap(),
            )
            .unwrap();
            fs::set_permissions(root.join("collabs"), fs::Permissions::from_mode(0o555)).unwrap();
            let e = replay(&root, &journal, true).unwrap_err();
            if installed {
                assert!(
                    e.0.contains("change is committed") && e.0.contains("reopening"),
                    "{e}"
                );
                assert!(journal.exists());
            } else {
                assert!(e.0.contains("Nothing was written"), "{e}");
                assert!(!journal.exists());
            }
            fs::set_permissions(root.join("collabs"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn journal_directory_is_synced_before_publishing_manifest() {
        let root = std::env::temp_dir().join(format!("layers-sync-order-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let mut journal = Journal::new(&root).unwrap();
        put(&journal.path.join("files/enrollment.toml"), b"new").unwrap();
        let snapshot = Snapshot {
            revision: "base".into(),
            files: BTreeMap::new(),
        };
        SYNC_EVENTS.with(|events| events.borrow_mut().clear());
        journal
            .publish(&root, &snapshot, &["enrollment.toml"])
            .unwrap();
        let events = SYNC_EVENTS.with(|events| events.borrow().clone());
        let published = events.iter().position(|event| event == "publish").unwrap();
        let journal_sync = format!("sync:{}", journal.path.display());
        assert!(events[..published].contains(&journal_sync), "{events:?}");
        drop(journal);
        fs::remove_dir_all(root).unwrap();
    }
}
