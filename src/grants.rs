//! The enrollment generator: a door's `grants.json` and `clients.json`, DERIVED from the
//! manifests, so the manifest is the one thing an operator edits.
//!
//! For every participant some manifest grants anything:
//!
//! - one grant, named by the participant's slug, whose scopes are the union over every
//!   manifest naming it: `urn:cap:layer:{verb}:{layer}` per verb it holds on each layer,
//!   and `urn:cap:collab:read:{name}` for each manifest it appears in;
//! - one `clients.json` entry per certificate fingerprint, mapping it to that grant, with
//!   `principal` = the participant's IRI (what the door mints, and so what every entry it
//!   writes is attributed to).
//!
//! Fingerprints come from `enrollment.toml` (a participant's name, as a manifest writes
//! it, to one fingerprint or a list), from the participant's own name when it is a host
//! client (`urn:iki:host:{host}:client:<fingerprint>`), or from a verified entitlement the
//! host applied ([`crate::config::ENTITLEMENTS_FILE`]). Nothing else.
//!
//! **Principals are opaque** (ledger #4556): every fingerprint and participant key below is
//! one peer's view of a principal, this host's, as a certificate showed itself to this door.
//! Treat it as opaque, never assume another peer sees the same string for the same party, and
//! never make `enrollment.toml`, `grants.json` or `clients.json` a table that services in
//! another sector read (ikigai-core's `docs/design/pairwise-identifiers.md`, task 2).
//!
//! **An entitlement grants what a manifest line would** (ledger #2009): for each layer it
//! names, `urn:cap:layer:{verb}:{layer}` per verb, and `urn:cap:collab:read:{name}` for each
//! collaboration that mounts the layer, unioned into the participant's one grant.
//!
//! **The join count is named, never derived** (ledger #3670): `urn:cap:layers:read:join-count`
//! goes to exactly the participants `join.count_readers` in `layers.toml` names
//! ([`crate::config::load_count_readers`]), added to the grant each already has or making one
//! that holds it alone, and to no one else. A joined identity never holds it: its grant is
//! written by the join, never here.
//!
//! **Administration is named, never derived** (ledger #4307): an administrative capability
//! (`urn:cap:layers:admin:*`) goes to exactly the participants the `[admin]` table of
//! `layers.toml` names ([`crate::config::load_admins`]), added to the grant each already has or
//! making one that holds it alone. No manifest grants one: [`crate::config::load_collabs`]
//! refuses a manifest naming one, so the generator never runs on it.
//!
//! **Isolation is structural here.** The generator reads only manifests that
//! [`crate::config::load_collabs`] accepted, and that refuses a manifest mounting a layer
//! another manifest mounts unless the layer is declared shared with both. So no grant this
//! writes can reach a layer the participant's own collaborations do not mount. And it
//! writes no `default` grant: a certificate it did not enroll is refused by the door.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use serde::Serialize;

use crate::at_rest::{private, private_file};
use crate::config::{Config, ConfigError, Participants};
use crate::endpoints::CAP_JOIN_COUNT;
use crate::name::{collab_cap, fold_fingerprint, layer_cap, Participant};

/// One `clients.json` entry, in the object form cli's door reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Client {
    /// The grant (in `grants.json`) this certificate is enrolled under.
    pub grant: String,
    /// The principal the door mints for it: the participant's IRI.
    pub principal: String,
    /// For humans reading the file and the door's log.
    pub label: String,
}

/// What the generator derived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Enrollment {
    /// Grant name → scopes, sorted.
    pub grants: BTreeMap<String, Vec<String>>,
    /// Fingerprint → client entry. Each key is one peer's view of a principal, this host's:
    /// opaque, never assumed to be what another peer sees (ledger #4556).
    pub clients: BTreeMap<String, Client>,
    /// Participants holding a grant but no certificate yet (no client entry written).
    pub unenrolled: Vec<String>,
    /// Participants with a certificate but no grant in any manifest (no client entry
    /// written: the door would refuse it anyway, and an entry naming no grant is noise).
    pub idle: Vec<String>,
    /// The grants `join.count_readers` gives the join count to.
    pub count_readers: Vec<String>,
    /// The grants the `[admin]` table gives administrative capabilities to, each with them.
    pub admins: BTreeMap<String, Vec<String>>,
}

/// Every certificate fingerprint, participant → fingerprints: `enrollment.toml`'s, with
/// every one `config`'s entitlements record added.
pub fn load_fingerprints(
    dir: &Path,
    config: &Config,
) -> Result<BTreeMap<String, BTreeSet<String>>, ConfigError> {
    let mut fingerprints = load_enrolled(dir, &config.participants)?;
    for entitled in &config.entitled {
        fingerprints
            .entry(entitled.participant.iri().to_string())
            .or_default()
            .insert(entitled.fingerprint.clone());
    }
    Ok(fingerprints)
}

/// Read `enrollment.toml` under `dir`: participant (as a manifest names it) → fingerprint
/// or fingerprints. Absent is no hand-enrolled certificate.
///
/// A fingerprint here is one peer's view of a principal, this host's door's: treat it as
/// opaque, never assume another peer sees the same string, and never share this table with a
/// service in another sector (ledger #4556).
pub(crate) fn load_enrolled(
    dir: &Path,
    participants: &Participants,
) -> Result<BTreeMap<String, BTreeSet<String>>, ConfigError> {
    let path = dir.join("enrollment.toml");
    let at = path.display();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(ConfigError(format!("read {at}: {e}"))),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| ConfigError(format!("{at}: {e}")))?;
    let mut fingerprints: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (key, value) in table {
        let participant =
            Participant::from_manifest_key(&key).map_err(|e| ConfigError(format!("{at}: {e}")))?;
        if !participants.names(participant.iri()) {
            return Err(ConfigError(format!(
                "{at}: `{key}` is no participant in participants.ttl"
            )));
        }
        let raw: Vec<String> = match value {
            toml::Value::String(s) => vec![s],
            toml::Value::Array(items) => items
                .into_iter()
                .map(|i| match i {
                    toml::Value::String(s) => Ok(s),
                    _ => Err(ConfigError(format!("{at}: `{key}` lists a non-string"))),
                })
                .collect::<Result<_, _>>()?,
            _ => {
                return Err(ConfigError(format!(
                    "{at}: `{key}` is a fingerprint or a list of them"
                )))
            }
        };
        let set = fingerprints
            .entry(participant.iri().to_string())
            .or_default();
        for fp in raw {
            set.insert(fold_fingerprint(&fp).ok_or_else(|| {
                ConfigError(format!(
                    "{at}: `{key}`: `{fp}` is not a SHA-256 fingerprint (64 hex digits)"
                ))
            })?);
        }
    }
    Ok(fingerprints)
}

/// Derive the enrollment from a checked configuration and the fingerprints.
pub fn generate(
    config: &Config,
    fingerprints: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Enrollment, ConfigError> {
    let mut scopes: BTreeMap<Participant, BTreeSet<String>> = BTreeMap::new();
    for manifest in config.collabs.values() {
        for mount in &manifest.mounts {
            for (participant, verbs) in &mount.grants {
                let held = scopes.entry(participant.clone()).or_default();
                held.insert(collab_cap(&manifest.name));
                held.extend(verbs.iter().map(|verb| layer_cap(verb, &mount.layer)));
            }
        }
    }
    for entitled in &config.entitled {
        let held = scopes.entry(entitled.participant.clone()).or_default();
        for (layer, verbs) in &entitled.grants {
            held.extend(verbs.iter().map(|verb| layer_cap(verb, layer)));
            for manifest in config.collabs.values() {
                if manifest.mounts.iter().any(|m| &m.layer == layer) {
                    held.insert(collab_cap(&manifest.name));
                }
            }
        }
    }
    for reader in &config.count_readers {
        scopes
            .entry(reader.clone())
            .or_default()
            .insert(CAP_JOIN_COUNT.to_string());
    }
    for (admin, caps) in &config.admins {
        scopes
            .entry(admin.clone())
            .or_default()
            .extend(caps.iter().cloned());
    }
    let mut enrollment = Enrollment {
        count_readers: config
            .count_readers
            .iter()
            .map(|p| p.slug().to_string())
            .collect(),
        admins: config
            .admins
            .iter()
            .map(|(p, caps)| (p.slug().to_string(), caps.iter().cloned().collect()))
            .collect(),
        ..Enrollment::default()
    };
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    for (participant, held) in &scopes {
        enrollment.grants.insert(
            participant.slug().to_string(),
            held.iter().cloned().collect(),
        );
        let mut certs: BTreeSet<String> = fingerprints
            .get(participant.iri())
            .cloned()
            .unwrap_or_default();
        certs.extend(participant.fingerprint().map(str::to_string));
        if certs.is_empty() {
            enrollment.unenrolled.push(participant.iri().to_string());
        }
        let label = config.participants.members[participant.iri()]
            .label
            .clone()
            .unwrap_or_else(|| participant.slug().to_string());
        for fp in certs {
            if let Some(other) = owner.insert(fp.clone(), participant.iri().to_string()) {
                return Err(ConfigError(format!(
                    "certificate {fp} is enrolled for both {other} and {}: one certificate \
                     names one actor",
                    participant.iri()
                )));
            }
            enrollment.clients.insert(
                fp,
                Client {
                    grant: participant.slug().to_string(),
                    principal: participant.iri().to_string(),
                    label: label.clone(),
                },
            );
        }
    }
    for (iri, certs) in fingerprints {
        if scopes.keys().any(|p| p.iri() == iri) {
            continue;
        }
        for fp in certs {
            if let Some(other) = owner.insert(fp.clone(), iri.clone()) {
                return Err(ConfigError(format!(
                    "certificate {fp} is enrolled for both {other} and {iri}"
                )));
            }
        }
        enrollment.idle.push(iri.clone());
    }
    Ok(enrollment)
}

/// Everything `ikigai-layers grants` derives from the configuration under `dir`: read and check
/// it ([`Config::load`]), read the fingerprints ([`load_fingerprints`]) and [`generate`]. One
/// function, so every caller (the `grants` and `onboard setup` subcommands) derives the same.
///
/// A `dir` that is not a directory, or that holds no manifest (`collabs/*.toml`), is refused:
/// every file the configuration reads is optional, so either would derive an enrollment that
/// grants no one anything, and writing it would replace the door's with an empty one.
pub fn derive(dir: &Path) -> Result<(Config, Enrollment), ConfigError> {
    let at = dir.display();
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(ConfigError(format!(
                "{at} is not a directory: pass the configuration directory, which holds \
                 collabs/*.toml; nothing written"
            )))
        }
        Err(e) => {
            return Err(ConfigError(format!(
                "the configuration directory {at} cannot be read ({e}): pass the directory \
                 that holds collabs/*.toml; nothing written"
            )))
        }
    }
    let config = Config::load(dir)?;
    let enrollment = derive_loaded(&config)?;
    Ok((config, enrollment))
}

/// Derive from the very configuration the host checked on the stage.
pub(crate) fn derive_loaded(config: &Config) -> Result<Enrollment, ConfigError> {
    let dir = &config.dir;
    let at = dir.display();
    if config.collabs.is_empty() {
        return Err(ConfigError(format!(
            "{at} holds no manifest (collabs/*.toml), so the enrollment would grant no one \
             anything: pass the configuration directory that holds the manifests; nothing \
             written"
        )));
    }
    let fingerprints = load_fingerprints(dir, config)?;
    generate(config, &fingerprints)
}

impl Enrollment {
    /// `grants.json`.
    pub fn grants_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(&self.grants).expect("a map of strings");
        text.push('\n');
        text
    }

    /// `clients.json`, with no `default`: an unenrolled certificate is refused.
    pub fn clients_json(&self) -> String {
        let mut text =
            serde_json::to_string_pretty(&serde_json::json!({ "clients": self.clients }))
                .expect("a map of strings");
        text.push('\n');
        text
    }

    /// Whether `dir` already holds exactly the two files [`write`](Self::write) would write.
    pub fn is_written(&self, dir: &Path) -> bool {
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        read("grants.json").as_deref() == Some(self.grants_json().as_str())
            && read("clients.json").as_deref() == Some(self.clients_json().as_str())
    }

    /// Write both files into `dir`, each atomically (a temporary file renamed over the
    /// old), so a door re-reading them per connection never sees half of one. Each is `0600`
    /// on unix, whatever the umask and whatever mode a file it replaces had.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        for (name, text) in [
            ("grants.json", self.grants_json()),
            ("clients.json", self.clients_json()),
        ] {
            let path = dir.join(name);
            let tmp = dir.join(format!(".{name}.tmp"));
            let fail = |e: String| format!("write {}: {e}", path.display());
            private_file()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)
                .and_then(|mut file| file.write_all(text.as_bytes()))
                .map_err(|e| fail(e.to_string()))?;
            // A temporary file left by an earlier run keeps its mode when opened: set it.
            private(&tmp).map_err(fail)?;
            std::fs::rename(&tmp, &path).map_err(|e| fail(e.to_string()))?;
        }
        Ok(())
    }
}
