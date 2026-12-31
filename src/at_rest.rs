//! Layer state, sealed at rest (ledger #2011).
//!
//! Every file the host writes under `<state>/{layer}/` holds [age](https://age-encryption.org/v1)
//! ciphertext sealed to the host's own POST-QUANTUM hybrid recipient (`mlkem768x25519`,
//! ML-KEM-768 + X25519, ledger #4713) and opened with the host's own identity, so the files, a
//! backup of them or a disk image are unreadable without the key, now and against a future
//! quantum computer that records them today:
//!
//! - an entry (`graphs/{author}/{id}.ttl`), a receipt (`receipts/{id}.ttl`, and a staged one
//!   under `receipts/.taking/`) and a tuple (`tuples/inbox/{cid}.tuple`) are each ONE age file;
//! - the feed (`feed.log`) stays a log of lines, so an append is still one synced write and a
//!   torn last line is still dropped on open: each line is one age file, base64 (standard
//!   alphabet, padded), so a line is `base64(age(event))`.
//!
//! age gives every file its own random file key, wrapped to the recipient, so this is
//! envelope encryption. The names keep their old suffixes (`.ttl`, `.tuple`, `.log`): what
//! is in a file says what it is (a sealed file begins `age-encryption.org/v1`).
//!
//! The KEY is an age identity file, as `age-keygen -pq -o` writes it, handed to
//! [`crate::Host::open`] as a PATH ([`StateKey::load`]), so a deployment can hand it over
//! from an in-memory credential store. It may hold several identities: files are sealed to
//! the FIRST (the current one) and opened with any. That is rotation: put a new identity first,
//! keep the old one after it, open the host once with [`Migration::Reseal`] (every file sealed
//! only to an older identity is sealed again, to the new one), then drop the old line.
//!
//! **Write hybrid, read everything.** The current identity must be a hybrid one
//! (`AGE-SECRET-KEY-PQ-1…`): the host never seals a file to X25519 alone. Any identity after it
//! may be X25519, so every file an older release sealed (X25519, every release from 0.3.0 to
//! 0.13.0) still opens. A key file whose FIRST identity is X25519, as every older release used,
//! is refused by [`crate::Host::open`] with what to do: open once with [`Migration::Reseal`],
//! which upgrades it in steps ([`crate::Host::open_with`]): it copies the key file
//! beside itself, writes a new hybrid identity on its first line (the old lines after it), copies
//! the state directory into `<state>/.before-hybrid-<time>/`, and seals every file again to the
//! hybrid identity. Each step says what it did in one line on stderr, is atomic (a temporary
//! file renamed into place) and is skipped when there is nothing for it to do, so a run that
//! stopped part-way is finished by running it again (the copy that belongs to the run is named
//! in `<state>/.reseal-under-way` until it finishes, [`RESEAL_MARK`]). An older release cannot
//! read a hybrid identity or a hybrid file: going back to one means restoring both copies, and
//! upgrading again copies the state again.
//!
//! On unix the file and the directory holding it must be closed to every other account
//! ([`StateKey::load`]): `age-keygen -o` writes a file that is.
//!
//! What this does NOT protect against: the running host itself, which must read entries to
//! validate them and evaluate matches, and anyone who holds the identity file. End-to-end
//! sealing is separate work (ledger #2013).
//!
//! ```
//! use ikigai_encrypt::age::{ExposeSecret, Identity};
//! use ikigai_layers::at_rest::{Migration, StateKey};
//!
//! # let dir = std::env::temp_dir().join(format!("ikigai-layers-key-doc-{}", std::process::id()));
//! # std::fs::create_dir_all(&dir).unwrap();
//! let path = dir.join("state.key");
//! // An operator runs `age-keygen -pq -o state.key`; this writes the same file.
//! std::fs::write(&path, format!("# created by age-keygen\n{}\n",
//!     ExposeSecret::expose_secret(&Identity::generate_pq().to_string()))).unwrap();
//! # #[cfg(unix)] {
//! #     use std::os::unix::fs::PermissionsExt;
//! #     std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
//! #     std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
//! # }
//! let key = StateKey::load(&path).expect("an age identity file");
//! assert!(key.recipient().starts_with("age1pq1") && key.is_post_quantum());
//! // A missing identity is refused, naming the path, never an empty layer.
//! let missing = StateKey::load(dir.join("absent.key")).unwrap_err();
//! assert!(missing.0.contains("absent.key") && missing.0.contains("does not exist"));
//! assert_eq!(Migration::default(), Migration::None);
//! # std::fs::remove_dir_all(&dir).unwrap();
//! ```

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use ikigai_encrypt::age::{Identity, Recipient};

use crate::config::ConfigError;

/// The file at the root of a state directory that says which key the directory is sealed to:
/// a fixed text, sealed to the host's recipient. [`crate::Host::open`] refuses an identity that
/// cannot open it before reading anything else, so a wrong key never opens an empty layer, and
/// it is written once the first open with a key has succeeded.
pub const KEY_CHECK: &str = "key-check.age";

/// What [`KEY_CHECK`] holds.
const KEY_CHECK_TEXT: &[u8] = b"ikigai-layers: this state directory is sealed to this key\n";

/// The first line of every age file (age v1, binary).
pub const MAGIC: &[u8] = b"age-encryption.org/v1";

/// What every sealed feed line begins with: the base64 of [`MAGIC`] (21 bytes, so exactly 28
/// characters and no padding).
const LINE_MAGIC: &str = "YWdlLWVuY3J5cHRpb24ub3JnL3Yx";

/// What [`crate::Host::open_with`] does with state that is not sealed to the current key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Migration {
    /// Refuse a state directory that holds any plaintext file, naming it and this option.
    /// Files sealed to any identity in the key file open; nothing is rewritten.
    #[default]
    None,
    /// Seal every plaintext state file in place (the one-time migration from a host that
    /// wrote plaintext), and seal again, to the current identity, every file sealed only to
    /// an older one (rotation). File by file, each through a `.partial` file renamed over the
    /// old one, so a file is whole in its old form or its new one; an interrupted run is
    /// resumed by running it again. Each layer is opened again afterwards, refusing plaintext,
    /// so a migration that left any behind fails the open.
    Reseal,
}

/// The host's key: an age identity file, read once, at open.
///
/// Cheap to clone (one shared allocation). Its `Debug` names the file and the current
/// recipient, never a secret.
#[derive(Clone)]
pub struct StateKey(Arc<KeyInner>);

struct KeyInner {
    path: PathBuf,
    identities: Vec<Identity>,
    recipient: Recipient,
}

impl std::fmt::Debug for StateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateKey")
            .field("path", &self.0.path)
            .field("recipient", &self.recipient())
            .finish()
    }
}

impl StateKey {
    /// Read the age identity file at `path`: one identity per line, hybrid
    /// (`AGE-SECRET-KEY-PQ-1…`) or X25519 (`AGE-SECRET-KEY-1…`), blank lines and `#` comments
    /// skipped, the first the current identity. Refused, naming the path and never echoing a
    /// line of it: a file that does not exist, cannot be read or holds no identity, and a line
    /// that is not an age identity (by its number). An X25519 current identity loads (it is
    /// what an older release used), and [`crate::Host::open`] refuses to seal to it.
    ///
    /// On unix, also refused before a byte of it is read, with the command that fixes it: a
    /// file owned by neither this account nor root, a file group or others can reach (a
    /// root-owned one may be readable by group root, as systemd's credential store writes
    /// it), and a directory holding it that is owned by neither, or that group or others can
    /// write without the sticky bit. A symbolic link is checked as well as the file it
    /// reaches, with the directory of each.
    pub fn load(path: impl AsRef<Path>) -> Result<StateKey, ConfigError> {
        let path = path.as_ref();
        let refuse = |why: String| {
            ConfigError(format!(
                "the state identity {}: {why}; the layer host seals its state to it and opens \
                 nothing without it",
                path.display()
            ))
        };
        let mut file = File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => refuse(
                "does not exist (an age identity file, as `age-keygen -o` writes one)".to_string(),
            ),
            _ => refuse(format!("cannot be read ({e})")),
        })?;
        #[cfg(unix)]
        check_key_access(path, &file).map_err(refuse)?;
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|e| refuse(format!("cannot be read ({e})")))?;
        let identities = ikigai_encrypt::age::parse_identities(&text).map_err(|e| match e {
            ikigai_encrypt::age::Error::BadKey { line, detail } => {
                refuse(format!("line {line} is not an age identity ({detail})"))
            }
            ikigai_encrypt::age::Error::NoKeys => refuse(
                "holds no age identity (expected a line AGE-SECRET-KEY-PQ-1…, as \
                 `age-keygen -pq` writes one)"
                    .to_string(),
            ),
            // `Error` is non-exhaustive; nothing else is a parse failure today.
            other => refuse(other.to_string()),
        })?;
        // `parse_identities` refuses an empty list, so there is a first.
        let recipient = identities[0].to_public();
        Ok(StateKey(Arc::new(KeyInner {
            path: path.to_path_buf(),
            identities,
            recipient,
        })))
    }

    /// The identity file this key was read from.
    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// The current recipient (`age1pq1…`, or `age1…` in a key file an older release used):
    /// what every file is sealed to now.
    pub fn recipient(&self) -> String {
        self.0.recipient.to_string()
    }

    /// Whether the current identity is a post-quantum hybrid one (`AGE-SECRET-KEY-PQ-1…`), the
    /// only kind [`crate::Host::open`] seals to.
    pub fn is_post_quantum(&self) -> bool {
        self.0.recipient.is_post_quantum()
    }

    /// The refusal of a host open over a key whose current identity is X25519, saying what to
    /// do; `None` for a hybrid one.
    pub(crate) fn refuse_classical(&self) -> Option<String> {
        (!self.is_post_quantum()).then(|| {
            format!(
                "the state identity {} begins with an X25519 identity, and this release seals \
                 layer state only to a post-quantum hybrid identity (ML-KEM-768 + X25519): \
                 open the host once with the migration option (`Migration::Reseal`), which \
                 keeps a copy of the key file, adds a hybrid identity on its first line and \
                 seals every file to it; or put a hybrid identity (`age-keygen -pq`) on the \
                 first line yourself, keep the old lines after it, and open with \
                 `Migration::Reseal`",
                self.path().display()
            )
        })
    }

    /// Step one of the upgrade from an older release: when the current identity is X25519,
    /// copy the key file to `<file>.before-hybrid` beside it (kept if it already holds the
    /// same bytes), then write the file again, atomically, with a new hybrid identity on its
    /// first line and every old line after it, and answer the key read back. A hybrid key is
    /// answered as it is, so the step runs once. Says what it did in one line on stderr.
    pub(crate) fn upgrade(&self) -> Result<StateKey, String> {
        if self.is_post_quantum() {
            return Ok(self.clone());
        }
        let path = self.path();
        let manual = "add a hybrid identity yourself: run `age-keygen -pq`, put its \
                      AGE-SECRET-KEY-PQ-1… line first in the key file with the old lines after \
                      it, and open with `Migration::Reseal` again";
        let target = std::fs::canonicalize(path)
            .ok()
            .filter(|t| t.is_file())
            .ok_or_else(|| {
                format!(
                    "the state identity {} is not a regular file this host can rewrite: {manual}",
                    path.display()
                )
            })?;
        let cannot = |e: String| {
            format!(
                "the state identity {} begins with an X25519 identity and cannot be upgraded \
                 in place ({e}): {manual}",
                path.display()
            )
        };
        let old = std::fs::read(&target).map_err(|e| cannot(e.to_string()))?;
        let backup = backup_beside(&target, ".before-hybrid", &old).map_err(cannot)?;
        // The copy's name made durable before the key file is rewritten.
        sync_dir(&holding_dir(&target)).map_err(cannot)?;
        let hybrid = Identity::generate_pq();
        let mut text = format!(
            "# A post-quantum hybrid (ML-KEM-768 + X25519) identity, added by ikigai-layers {} \
             (ledger #4713): the current one.\n# public key: {}\n{}\n# The identity file \
             before it, kept so the files sealed to it open:\n",
            env!("CARGO_PKG_VERSION"),
            hybrid.to_public(),
            ikigai_encrypt::age::ExposeSecret::expose_secret(&hybrid.to_string()),
        )
        .into_bytes();
        text.extend_from_slice(&old);
        if !old.ends_with(b"\n") {
            text.push(b'\n');
        }
        replace(&target, &text).map_err(cannot)?;
        // The rename made durable before a single file is sealed to the new identity: a power
        // loss must never keep resealed state while losing the identity it was sealed to.
        sync_dir(&holding_dir(&target)).map_err(cannot)?;
        let key = StateKey::load(path).map_err(|e| e.0)?;
        eprintln!(
            "ikigai-layers: added a post-quantum hybrid identity on the first line of the state \
             identity {}, so state is sealed to it from now on; the file as it was is kept at {}",
            path.display(),
            backup.display()
        );
        Ok(key)
    }
}

/// What an upgrade kept that an older release can read and a quantum computer could one day
/// open: the copies of the state directory (`<state>/.before-hybrid-*/`), the copies of the key
/// file beside it (`<key>.before-hybrid*`) and any X25519 identity in the key file. Empty when
/// none remains.
pub(crate) fn classical_leftovers(state_dir: &Path, key: &StateKey) -> Vec<String> {
    let mut found: Vec<String> = state_backups(state_dir)
        .into_iter()
        .map(|p| format!("{}/", p.display()))
        .collect();
    let file = std::fs::canonicalize(key.path()).unwrap_or_else(|_| key.path().to_path_buf());
    if let (Some(dir), Some(name)) = (file.parent(), file.file_name()) {
        let prefix = format!("{}.before-hybrid", name.to_string_lossy());
        let mut copies: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .map(|e| e.path())
            .collect();
        copies.sort();
        found.extend(copies.iter().map(|p| p.display().to_string()));
    }
    let classical = key
        .0
        .identities
        .iter()
        .filter(|i| !i.is_post_quantum())
        .count();
    if classical > 0 {
        let lines = if classical == 1 { "line" } else { "lines" };
        found.push(format!(
            "the X25519 identity {lines} in {}",
            key.path().display()
        ));
    }
    found
}

/// Say, in one line on stderr at every open, what [`classical_leftovers`] found, and what to do
/// with it once going back to an older release is no longer needed.
pub(crate) fn remind_leftovers(state_dir: &Path, key: &StateKey) {
    let found = classical_leftovers(state_dir, key);
    if found.is_empty() {
        return;
    }
    eprintln!(
        "ikigai-layers: still kept from before the post-quantum upgrade, sealed to X25519 or \
         holding an X25519 identity: {}; once you no longer need to go back to an older \
         release, delete the copies, and drop the X25519 identity from the key file after an \
         open with `Migration::Reseal` has sealed every file to its first identity",
        found.join(", ")
    );
}

/// Copy `bytes` (what `path` holds) to `<path><suffix>` beside it, `0600`, through a renamed
/// temporary file, unless that copy already holds them; when it holds something else, to
/// `<path><suffix>-<unix seconds>`. Answers the copy.
fn backup_beside(path: &Path, suffix: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    let mut backup = PathBuf::from(name);
    match std::fs::read(&backup) {
        Ok(held) if held == bytes => return Ok(backup),
        Ok(_) => {
            let mut stamped = backup.into_os_string();
            stamped.push(format!("-{}", unix_seconds()));
            backup = PathBuf::from(stamped);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("read {}: {e}", backup.display())),
    }
    replace(&backup, bytes)?;
    Ok(backup)
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Who a file or directory belongs to and its permission bits.
#[cfg(unix)]
#[derive(Clone, Copy)]
struct Access {
    uid: u32,
    gid: u32,
    mode: u32,
}

#[cfg(unix)]
impl Access {
    fn of(meta: &std::fs::Metadata) -> Access {
        use std::os::unix::fs::MetadataExt;
        Access {
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode() & 0o7777,
        }
    }

    /// Owned by this account or by root, the only accounts a key may depend on.
    fn trusted_owner(self, me: u32) -> bool {
        self.uid == me || self.uid == 0
    }
}

/// The refusal for an identity file open to another account, if it is. `file` is the opened
/// file's own attributes, so what is checked is what is read.
#[cfg(unix)]
fn key_file_refusal(path: &Path, file: Access, me: u32) -> Option<String> {
    let word = shell_word(path);
    let fix = if file.uid == me {
        format!("`chmod 600 {word}`")
    } else {
        format!("`chown {me} {word}` and `chmod 600 {word}`")
    };
    if !file.trusted_owner(me) {
        return Some(format!(
            "is owned by uid {}, not by this account (uid {me}) or root: run {fix}",
            file.uid
        ));
    }
    // systemd's credential store leaves a root-owned file whose group bits are the mask of
    // the ACL naming the service.
    let group_read_ok = file.uid == 0 && file.gid == 0 && file.mode & 0o020 == 0;
    let closed = if group_read_ok { 0o007 } else { 0o077 };
    (file.mode & closed != 0).then(|| {
        format!(
            "has mode {:04o}, which another account could read or write: run {fix}",
            file.mode
        )
    })
}

/// The refusal for a directory holding an identity file, if another account could change
/// what it holds.
#[cfg(unix)]
fn key_dir_refusal(dir: &Path, access: Access, me: u32) -> Option<String> {
    let word = shell_word(dir);
    if !access.trusted_owner(me) {
        return Some(format!(
            "is in directory {}, owned by uid {}, not by this account (uid {me}) or root: run \
             `chown {me} {word}`",
            dir.display(),
            access.uid
        ));
    }
    let sticky = access.mode & 0o1000 != 0;
    (access.mode & 0o022 != 0 && !sticky).then(|| {
        format!(
            "is in directory {}, mode {:04o}, which another account could write: run \
             `chmod go-w {word}`",
            dir.display(),
            access.mode
        )
    })
}

/// Refuse the opened identity file at `path` if another account could read or replace it.
#[cfg(unix)]
fn check_key_access(path: &Path, file: &File) -> Result<(), String> {
    let unchecked = |e: std::io::Error| format!("cannot be checked ({e})");
    let me = rustix::process::geteuid().as_raw();
    let opened = file.metadata().map_err(unchecked)?;
    // Reading a directory fails, and says so.
    if opened.is_dir() {
        return Ok(());
    }
    if let Some(why) = key_file_refusal(path, Access::of(&opened), me) {
        return Err(why);
    }
    let mut dirs = vec![holding_dir(path)];
    let entry = std::fs::symlink_metadata(path).map_err(unchecked)?;
    if entry.is_symlink() {
        let link = Access::of(&entry);
        if !link.trusted_owner(me) {
            return Err(format!(
                "is a symbolic link owned by uid {}, not by this account (uid {me}) or root: \
                 replace it with a link this account owns",
                link.uid
            ));
        }
        // A pipe handed over as `/dev/fd/N` resolves to no path.
        if opened.is_file() {
            dirs.push(holding_dir(&path.canonicalize().map_err(unchecked)?));
        }
    }
    for dir in dirs {
        let access = Access::of(&std::fs::metadata(&dir).map_err(unchecked)?);
        if let Some(why) = key_dir_refusal(&dir, access, me) {
            return Err(why);
        }
    }
    Ok(())
}

/// The directory `path` names its entry in; a bare file name is in the current one.
#[cfg(unix)]
fn holding_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// `path` as one shell word: as it is when that is safe to paste, else single-quoted.
#[cfg(unix)]
fn shell_word(path: &Path) -> String {
    let text = path.display().to_string();
    if text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-+=:@,".contains(&b))
    {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Why a file did not open.
#[derive(Debug)]
pub(crate) enum Unsealed {
    /// It is not age ciphertext: plaintext from before state was sealed, or something else.
    Plaintext,
    /// It is age ciphertext, and no identity in the key file opens it.
    NoMatchingKey,
    /// It begins as age ciphertext and does not open whole: torn, truncated or altered.
    Corrupt(String),
}

impl Unsealed {
    /// The reason, for a refusal that names `what`.
    pub(crate) fn about(&self, what: &Path) -> String {
        match self {
            Unsealed::Plaintext => format!(
                "{} is not sealed (plaintext from before layer state was encrypted at rest?): \
                 open the host once with the migration option (`Migration::Reseal`) to seal \
                 it in place",
                what.display()
            ),
            Unsealed::NoMatchingKey => format!(
                "{} is sealed to a key the state identity does not hold: the identity file \
                 lacks the key it was sealed to",
                what.display()
            ),
            Unsealed::Corrupt(why) => format!("{} does not open whole ({why})", what.display()),
        }
    }
}

/// How one host seals and opens its state files: its key, and whether a read accepts
/// plaintext (only while a [`Migration::Reseal`] opens a layer to seal it).
#[derive(Clone, Debug)]
pub struct Sealer {
    key: StateKey,
    plaintext: bool,
}

impl Sealer {
    /// Seal with `key`; every read refuses plaintext.
    pub fn new(key: &StateKey) -> Sealer {
        Sealer {
            key: key.clone(),
            plaintext: false,
        }
    }

    /// Seal with `key`; a read passes plaintext through, so state written before it was
    /// sealed can be read in order to seal it.
    pub(crate) fn migrating(key: &StateKey) -> Sealer {
        Sealer {
            key: key.clone(),
            plaintext: true,
        }
    }

    /// Seal `plaintext` to the current recipient, as binary age. Refused for an X25519 one:
    /// the host writes hybrid files only ([`crate::Host::open`] refuses such a key first).
    pub(crate) fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if let Some(why) = self.key.refuse_classical() {
            return Err(why);
        }
        ikigai_encrypt::age::seal(plaintext, std::slice::from_ref(&self.key.0.recipient))
            .map_err(|e| format!("seal: {e}"))
    }

    /// Open a file's bytes with any identity in the key file (or pass plaintext through,
    /// migrating).
    ///
    /// A file that is empty or a proper prefix of an age header is a write that never
    /// completed (torn), never plaintext: [`Unsealed::Corrupt`].
    pub(crate) fn open(&self, bytes: &[u8]) -> Result<Vec<u8>, Unsealed> {
        if is_plaintext(bytes) {
            return if self.plaintext {
                Ok(bytes.to_vec())
            } else {
                Err(Unsealed::Plaintext)
            };
        }
        if !bytes.starts_with(MAGIC) {
            return Err(Unsealed::Corrupt(
                "torn: empty, or part of an age header".into(),
            ));
        }
        open_with(bytes, &self.key.0.identities)
    }

    /// Whether `bytes` are sealed and the CURRENT identity opens them: a file that needs no
    /// [`Migration::Reseal`].
    pub(crate) fn is_current(&self, bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC) && open_with(bytes, &self.key.0.identities[..1]).is_ok()
    }

    /// Read the file at `path` and open it as UTF-8 text; the refusal names the file.
    pub(crate) fn read_text(&self, path: &Path) -> Result<String, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let opened = self.open(&bytes).map_err(|why| why.about(path))?;
        String::from_utf8(opened).map_err(|_| format!("{} is not UTF-8", path.display()))
    }

    /// Seal one feed line (without its newline) as `base64(age(line))`.
    pub(crate) fn seal_line(&self, line: &str) -> Result<String, String> {
        Ok(base64::engine::general_purpose::STANDARD.encode(self.seal(line.as_bytes())?))
    }

    /// Open one feed line (without its newline).
    pub(crate) fn open_line(&self, line: &str) -> Result<String, Unsealed> {
        if line_is_plaintext(line) {
            return if self.plaintext {
                Ok(line.to_string())
            } else {
                Err(Unsealed::Plaintext)
            };
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(line)
            .map_err(|e| Unsealed::Corrupt(format!("not base64: {e}")))?;
        let opened = open_with(&bytes, &self.key.0.identities)?;
        String::from_utf8(opened).map_err(|_| Unsealed::Corrupt("not UTF-8".into()))
    }

    /// Whether a feed line is sealed and the current identity opens it.
    pub(crate) fn is_current_line(&self, line: &str) -> bool {
        line.starts_with(LINE_MAGIC)
            && base64::engine::general_purpose::STANDARD
                .decode(line)
                .is_ok_and(|bytes| self.is_current(&bytes))
    }
}

/// Open `bytes` with whichever of `identities` matches: a whole file sealed to none of them is
/// [`Unsealed::NoMatchingKey`], and every other failure (not age, an altered header, a torn or
/// altered payload, a contained panic) is [`Unsealed::Corrupt`].
fn open_with(bytes: &[u8], identities: &[Identity]) -> Result<Vec<u8>, Unsealed> {
    ikigai_encrypt::age::open(bytes, identities).map_err(|e| match e {
        ikigai_encrypt::age::Error::NoMatchingKey => Unsealed::NoMatchingKey,
        other => Unsealed::Corrupt(other.to_string()),
    })
}

/// The stanza age writes for an X25519 recipient.
const X25519_STANZA: &[u8] = b"-> X25519 ";

/// Whether a file is sealed to an X25519 recipient, as every older release sealed: read from
/// the header alone, with no key. Plaintext and a torn file are not. (age also writes random
/// `-grease` stanzas, which name no recipient.)
pub(crate) fn sealed_classical(bytes: &[u8]) -> bool {
    // The header is the magic line, then stanzas, each a `-> ` line and its body, then `---`.
    bytes.starts_with(MAGIC)
        && bytes
            .split(|&b| b == b'\n')
            .skip(1)
            .take_while(|line| !line.starts_with(b"---"))
            .any(|line| line.starts_with(X25519_STANZA))
}

/// [`sealed_classical`] for a feed: any line sealed to an X25519 recipient.
pub(crate) fn feed_sealed_classical(text: &str) -> bool {
    text.lines().any(|line| {
        base64::engine::general_purpose::STANDARD
            .decode(line)
            .is_ok_and(|bytes| sealed_classical(&bytes))
    })
}

/// Step two of the upgrade from an older release: when any of `files` is sealed to X25519
/// ([`sealed_classical`]), copy the state directory (all of it but its lock, earlier copies
/// and any plaintext file, which is never kept in the clear) into
/// `<state>/.before-hybrid-<unix seconds>/`, through a `.partial` directory
/// renamed into place, before anything in it is sealed again, and say so in one line on
/// stderr. Answers the copy, or `None` when nothing needs it, so a run after a finished one
/// copies nothing. A name that begins with a dot is never a layer's.
///
/// Which copy belongs to the reseal under way is recorded in [`RESEAL_MARK`] (ledger #5508):
/// written, naming the copy, BEFORE the copy is made, and removed by [`finish_reseal`] once
/// every file is sealed again. A run that finds the mark naming a copy that holds something,
/// and some file already sealed to a hybrid identity, resumes a stopped one: that copy is the
/// state as the older release left it, and a new one would hold files the stopped run had
/// already sealed again, so it is kept and nothing is copied. With no such file the mark may
/// have been left behind when the operator went back, so the state is copied again. Without the mark (no reseal is under way, or 0.14.0 to 0.14.2 stopped one, which
/// wrote none), a copy is made whenever a file is still sealed to X25519, however the key
/// file begins, so a second upgrade after going back copies what the older release wrote.
/// The one exception is a stopped run of 0.14.0 to 0.14.2 that can be told apart: `resuming`
/// (the key file already began with a hybrid identity), a copy that holds something, and some
/// file already sealed to a hybrid identity, which no older release writes. That copy is the
/// first, so it is marked and kept. When it cannot tell, it copies: an extra copy is better
/// than none.
pub(crate) fn backup_state(
    state_dir: &Path,
    files: &[PathBuf],
    resuming: bool,
) -> Result<Option<PathBuf>, String> {
    let mark = state_dir.join(RESEAL_MARK);
    let marked = match std::fs::read_to_string(&mark) {
        Ok(name) => Some(name.trim().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read {}: {e}", mark.display())),
    };
    let mut needed = false;
    let mut resealed = false;
    for file in files {
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("read {}: {e}", file.display())),
        };
        if file.file_name().is_some_and(|n| n == "feed.log") {
            let text = String::from_utf8_lossy(&bytes);
            needed |= feed_sealed_classical(&text);
            resealed |= text.lines().any(|line| {
                base64::engine::general_purpose::STANDARD
                    .decode(line)
                    .is_ok_and(|bytes| sealed_hybrid(&bytes))
            });
        } else {
            needed |= sealed_classical(&bytes);
            resealed |= sealed_hybrid(&bytes);
        }
    }
    if !needed {
        return Ok(None);
    }
    if let Some(name) = &marked {
        if resealed && is_backup_name(name) && holds_copy(&state_dir.join(name)) {
            return Ok(None);
        }
    }
    if marked.is_none() && resuming && resealed {
        if let Some(first) = state_backups(state_dir)
            .into_iter()
            .rev()
            .find(|copy| holds_copy(copy))
        {
            let name = first.file_name().unwrap_or_default().to_string_lossy();
            replace(&mark, name.as_bytes())?;
            sync_dir(state_dir)?;
            return Ok(None);
        }
    }
    // A copy a crashed run left half-made is not a backup.
    for entry in
        std::fs::read_dir(state_dir).map_err(|e| format!("read {}: {e}", state_dir.display()))?
    {
        let entry = entry.map_err(|e| format!("read {}: {e}", state_dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(BACKUP_PREFIX) && name.ends_with(crate::channel::PARTIAL) {
            std::fs::remove_dir_all(entry.path())
                .map_err(|e| format!("remove {}: {e}", entry.path().display()))?;
        }
    }
    let name = format!("{BACKUP_PREFIX}{}", unix_seconds());
    let mut target = state_dir.join(&name);
    let mut n = 1;
    while target.exists() {
        target = state_dir.join(format!("{name}-{n}"));
        n += 1;
    }
    // The mark first: a crash before the copy is renamed into place leaves it naming no copy,
    // and nothing is sealed again until the copy is there, so the next run copies again.
    let target_name = target.file_name().unwrap_or_default().to_string_lossy();
    replace(&mark, target_name.as_bytes())?;
    let partial = PathBuf::from(format!("{}{}", target.display(), crate::channel::PARTIAL));
    copy_state(state_dir, &partial, true)?;
    std::fs::rename(&partial, &target)
        .map_err(|e| format!("rename {} to {}: {e}", partial.display(), target.display()))?;
    // The copy's name made durable before a single file in the state is sealed again.
    sync_dir(state_dir)?;
    eprintln!(
        "ikigai-layers: copied the state directory {} to {} before sealing it to the hybrid \
         identity; that copy is sealed as an older release left it, so delete it once you no \
         longer need to go back",
        state_dir.display(),
        target.display()
    );
    Ok(Some(target))
}

/// The file in the state directory that says a reseal is under way and names, on its one
/// line, the copy of the state directory that belongs to it (ledger #5508). An open with
/// [`Migration::Reseal`] writes it before the copy is made and removes it once every file is
/// sealed again. Its name begins with a dot, so it is never a layer's.
pub const RESEAL_MARK: &str = ".reseal-under-way";

/// After every file is sealed again by an open with [`Migration::Reseal`]: remove
/// [`RESEAL_MARK`], so the next upgrade (after going back to an older release) copies again.
pub(crate) fn finish_reseal(state_dir: &Path) -> Result<(), String> {
    let mark = state_dir.join(RESEAL_MARK);
    match std::fs::remove_file(&mark) {
        Ok(()) => sync_dir(state_dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", mark.display())),
    }
}

/// Whether `name` is that of a complete copy of the state directory, and nothing more (no
/// path separator, no `.partial`).
fn is_backup_name(name: &str) -> bool {
    name.starts_with(BACKUP_PREFIX)
        && !name.ends_with(crate::channel::PARTIAL)
        && !name.contains(['/', '\\'])
}

/// Whether a copy of the state directory holds anything: an empty `.before-hybrid-*` folder,
/// left after its contents were moved back, is not a copy.
fn holds_copy(copy: &Path) -> bool {
    std::fs::read_dir(copy).is_ok_and(|mut entries| entries.next().is_some())
}

/// Whether a file is a complete age file sealed to a recipient that is not X25519 (a hybrid
/// one, which no release before 0.14.0 wrote): read from the header alone, with no key.
fn sealed_hybrid(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
        && !sealed_classical(bytes)
        && bytes
            .split(|&b| b == b'\n')
            .skip(1)
            .any(|line| line.starts_with(b"---"))
}

/// The complete copies of the state directory an upgrade kept (not a half-made `.partial`
/// one), oldest first.
fn state_backups(state_dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(state_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(BACKUP_PREFIX)
                && !name.ends_with(crate::channel::PARTIAL)
                && e.file_type().is_ok_and(|k| k.is_dir())
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// Make a rename or a new entry in `dir` durable: sync the directory itself (unix; elsewhere a
/// rename is as durable as the platform makes it).
pub(crate) fn sync_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("sync {}: {e}", dir.display()))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// What the name of every copy of the state directory an upgrade with
/// [`Migration::Reseal`] keeps begins with: `<state>/.before-hybrid-<unix seconds>/`.
pub const BACKUP_PREFIX: &str = ".before-hybrid-";

/// Copy the tree at `from` to `to` (`0700` directories, `0600` files); at the top, without the
/// lock, the reseal's mark and earlier copies.
fn copy_state(from: &Path, to: &Path, top: bool) -> Result<(), String> {
    private_dir(to)?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("read {}: {e}", from.display()))?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if top && (text == "host.lock" || text == RESEAL_MARK || text.starts_with(BACKUP_PREFIX)) {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
        if kind.is_dir() {
            copy_state(&entry.path(), &to.join(&name), false)?;
        } else if kind.is_file() {
            let bytes = std::fs::read(entry.path())
                .map_err(|e| format!("read {}: {e}", entry.path().display()))?;
            // Plaintext from before state was sealed (a release before 0.3.0) is sealed in
            // place by the same run; a copy of it would keep it in the clear.
            let plain = if text == "feed.log" {
                feed_is_plaintext(&String::from_utf8_lossy(&bytes))
            } else {
                is_plaintext(&bytes) && !text.ends_with(".err") && !top
            };
            if plain {
                continue;
            }
            private_file()
                .write(true)
                .create_new(true)
                .open(to.join(&name))
                .and_then(|mut file| {
                    file.write_all(&bytes)?;
                    file.sync_all()
                })
                .map_err(|e| format!("write {}: {e}", to.join(&name).display()))?;
        }
    }
    sync_dir(to)
}

/// Whether a file's first bytes say it is plaintext: non-empty, and not (a prefix of) an age
/// file. A torn write of a sealed file is a prefix of one, so it is not plaintext.
pub(crate) fn is_plaintext(bytes: &[u8]) -> bool {
    let n = bytes.len().min(MAGIC.len());
    n > 0 && bytes[..n] != MAGIC[..n]
}

/// Whether a feed's text holds a plaintext line (a torn last line included, judged the same
/// way as [`is_plaintext`]).
pub(crate) fn feed_is_plaintext(text: &str) -> bool {
    text.lines().any(line_is_plaintext)
}

fn line_is_plaintext(line: &str) -> bool {
    let n = line.len().min(LINE_MAGIC.len());
    n > 0 && line.as_bytes()[..n] != LINE_MAGIC.as_bytes()[..n]
}

/// Options for a file only this host reads: created `0600` on unix.
pub(crate) fn private_file() -> OpenOptions {
    #[allow(unused_mut)] // the mode is set on unix only
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Create `dir` (and its missing parents) `0700` on unix, and make `dir` itself `0700` if it
/// already existed with another mode.
pub(crate) fn private_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|e| format!("create {}: {e}", dir.display()))?;
    #[cfg(unix)]
    set_mode(dir, 0o700)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let current = std::fs::symlink_metadata(path)
        .map_err(|e| format!("stat {}: {e}", path.display()))?
        .permissions()
        .mode()
        & 0o7777;
    if current != mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Make a file this host wrote (or one a library it calls wrote for it) `0600`.
pub(crate) fn private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    set_mode(path, 0o600)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Every directory under `root` (itself included) `0700` and every file `0600`, on unix:
/// state written before modes were set explicitly, and files a library the host calls
/// created with the process's umask. Symbolic links are neither followed nor changed.
pub(crate) fn tighten(root: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            set_mode(&dir, 0o700)?;
            let entries =
                std::fs::read_dir(&dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
                let kind = entry
                    .file_type()
                    .map_err(|e| format!("stat {}: {e}", entry.path().display()))?;
                if kind.is_dir() {
                    dirs.push(entry.path());
                } else if kind.is_file() {
                    set_mode(&entry.path(), 0o600)?;
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

/// Replace the file at `path` with `bytes`, atomically: written whole and synced to
/// `.{name}.partial` beside it (a name no reader takes for a record), then renamed over it.
/// A failure removes the partial file and leaves the old one as it was.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let partial = path.with_file_name(format!(".{name}{}", crate::channel::PARTIAL));
    let written = private_file()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&partial)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(|e| format!("write {}: {e}", partial.display()))
        .and_then(|()| {
            std::fs::rename(&partial, path).map_err(|e| format!("replace {}: {e}", path.display()))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

/// Check, and once an open has succeeded write, [`KEY_CHECK`] in `state_dir`.
pub(crate) struct KeyCheck {
    path: PathBuf,
    found: bool,
}

impl KeyCheck {
    /// Refuse a key that cannot open the state directory's [`KEY_CHECK`]; before anything
    /// else is read, so a wrong key opens nothing.
    pub(crate) fn verify(state_dir: &Path, key: &StateKey) -> Result<KeyCheck, String> {
        let path = state_dir.join(KEY_CHECK);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(KeyCheck { path, found: false })
            }
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        match Sealer::new(key).open(&bytes) {
            Ok(text) if text == KEY_CHECK_TEXT => Ok(KeyCheck { path, found: true }),
            Ok(_) => Err(format!(
                "{} opens, but does not hold what a layer host writes there",
                path.display()
            )),
            Err(Unsealed::NoMatchingKey) => Err(format!(
                "the state identity {} does not open this state directory: {} was sealed to \
                 another key (a wrong identity file, or one that lost the key this state was \
                 sealed to)",
                key.path().display(),
                path.display()
            )),
            Err(why) => Err(why.about(&path)),
        }
    }

    /// After a successful open: write the check if there was none, or seal it again to the
    /// current identity when `reseal` and it is sealed only to an older one.
    pub(crate) fn settle(&self, key: &StateKey, reseal: bool) -> Result<(), String> {
        let sealer = Sealer::new(key);
        let write = !self.found
            || (reseal && !std::fs::read(&self.path).is_ok_and(|bytes| sealer.is_current(&bytes)));
        if write {
            replace(&self.path, &sealer.seal(KEY_CHECK_TEXT)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_magic_is_the_base64_of_the_magic() {
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(MAGIC),
            LINE_MAGIC
        );
    }

    #[test]
    fn a_torn_sealed_file_is_not_plaintext() {
        assert!(!is_plaintext(b""));
        assert!(!is_plaintext(b"age-enc"));
        assert!(!is_plaintext(b"age-encryption.org/v1\n-> X25519"));
        assert!(is_plaintext(b"<urn:a> <urn:b> <urn:c> ."));
        assert!(!feed_is_plaintext("YWdlLWVu"));
        assert!(feed_is_plaintext(
            "1\t2026-10-10T00:00:00Z\tsay\turn:x\turn:y\n"
        ));
    }

    #[cfg(unix)]
    const ME: u32 = 1000;

    #[cfg(unix)]
    fn file_refused(uid: u32, gid: u32, mode: u32) -> Option<String> {
        key_file_refusal(Path::new("/k/state.key"), Access { uid, gid, mode }, ME)
    }

    #[cfg(unix)]
    fn dir_refused(uid: u32, mode: u32) -> Option<String> {
        let access = Access {
            uid,
            gid: uid,
            mode,
        };
        key_dir_refusal(Path::new("/k"), access, ME)
    }

    #[cfg(unix)]
    #[test]
    fn a_key_is_refused_unless_its_owner_is_this_account_or_root() {
        assert!(file_refused(ME, ME, 0o600).is_none());
        assert!(file_refused(0, 0, 0o400).is_none());
        let other = file_refused(1001, ME, 0o600).unwrap();
        assert!(other.contains("uid 1001"), "{other}");
        assert!(
            other.contains("`chown 1000 /k/state.key` and `chmod 600 /k/state.key`"),
            "{other}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_a_root_owned_key_may_be_readable_by_group_root() {
        // What systemd's credential store leaves.
        assert!(file_refused(0, 0, 0o440).is_none());
        for (uid, gid, mode) in [
            (0, 1001, 0o440),
            (ME, 0, 0o640),
            (0, 0, 0o460),
            (0, 0, 0o444),
        ] {
            let refused = file_refused(uid, gid, mode).unwrap();
            assert!(refused.contains("chmod 600"), "{refused}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_key_directory_is_refused_unless_only_its_owner_can_change_it() {
        assert!(dir_refused(0, 0o755).is_none());
        assert!(dir_refused(ME, 0o700).is_none());
        assert!(dir_refused(0, 0o1777).is_none());
        assert!(dir_refused(0, 0o775).unwrap().contains("`chmod go-w /k`"));
        let other = dir_refused(1001, 0o1777).unwrap();
        assert!(other.contains("`chown 1000 /k`"), "{other}");
    }
}
