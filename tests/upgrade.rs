//! The upgrade from every older release (ledger #4713): state written by each published
//! release, 0.2.0 to 0.13.0, opens with this release. 0.2.x wrote plaintext and had no key
//! (and no git tags: its fixtures come from its `.crate` files on crates.io); every release
//! from v0.3.0 sealed to X25519. Each fixture under `tests/fixtures/older/v*`
//! was generated FROM that release by `tests/fixtures/older/generate.sh <version>` (see
//! there): the release's own test helpers minted an X25519 identity (`state.key`, a
//! throwaway key, never a real one), sealed two entries, two offers and a take to it, and the
//! state directory was copied out. Every such state is refused by a plain open, saying what to
//! do, and upgraded by one open with `Migration::Reseal`: a hybrid identity on the key file's
//! first line, every file sealed to it, a reader seeing everything the old release wrote.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use std::path::{Path, PathBuf};

use common::*;
use ikigai_core::Capability;
use ikigai_layers::{Host, Migration, StateKey};

const BODY: &str = "canary-body-2011";
const TITLE: &str = "Task canary";

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Every regular file under `dir`, recursively.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                out.push(entry.path());
            }
        }
    }
    out
}

/// Whether an age file's header names an X25519 recipient.
fn x25519(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes)
        .lines()
        .take_while(|l| !l.starts_with("---"))
        .any(|l| l.starts_with("-> X25519 "))
}

/// Whether any layer file, feed line or the key check (not the copies an upgrade keeps) is
/// still sealed to X25519.
fn any_x25519(state: &Path) -> bool {
    use base64::Engine;
    files(state).iter().any(|file| {
        let rel = file
            .strip_prefix(state)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if rel.starts_with(ikigai_layers::at_rest::BACKUP_PREFIX) {
            return false;
        }
        let bytes = std::fs::read(file).unwrap();
        if file.file_name().is_some_and(|n| n == "feed.log") {
            String::from_utf8_lossy(&bytes).lines().any(|line| {
                base64::engine::general_purpose::STANDARD
                    .decode(line)
                    .is_ok_and(|b| x25519(&b))
            })
        } else {
            x25519(&bytes)
        }
    })
}

/// The first layer file or feed line, or the key check, still plaintext, as every 0.2.x
/// release wrote them (not an intray `.err` note, nor a copy an upgrade keeps).
fn any_plaintext(state: &Path) -> Option<PathBuf> {
    files(state).into_iter().find(|file| {
        let rel = file
            .strip_prefix(state)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        // At the root only the key check is sealed (the feed epoch and the lock never are).
        let top = file.parent() == Some(state);
        if rel.starts_with(ikigai_layers::at_rest::BACKUP_PREFIX)
            || file.extension().is_some_and(|x| x == "err")
            || (top && rel != ikigai_layers::at_rest::KEY_CHECK)
        {
            return false;
        }
        let bytes = std::fs::read(file).unwrap();
        if file.file_name().is_some_and(|n| n == "feed.log") {
            String::from_utf8_lossy(&bytes)
                .lines()
                .any(|line| !line.starts_with("YWdlLWVuY3J5cHRpb24ub3JnL3Yx"))
        } else {
            !bytes.is_empty() && !bytes.starts_with(ikigai_layers::at_rest::MAGIC)
        }
    })
}

/// The checked-in fixtures, one per published release.
fn tags() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/older");
    let mut out: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

#[test]
fn there_is_a_fixture_for_every_published_release() {
    let names: Vec<String> = tags()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    for tag in [
        "v0.3.0", "v0.3.1", "v0.4.0", "v0.5.0", "v0.5.1", "v0.6.0", "v0.7.0", "v0.7.1", "v0.8.0",
        "v0.9.0", "v0.9.4", "v0.10.0", "v0.10.1", "v0.10.2", "v0.10.3", "v0.10.4", "v0.10.5",
        "v0.11.0", "v0.12.0", "v0.12.1", "v0.13.0",
        // 0.2.x: no git tags, published on crates.io (0.2.1 and 0.2.3 never were).
        "v0.2.0", "v0.2.2", "v0.2.4", "v0.2.5", "v0.2.6", "v0.2.7", "v0.2.8", "v0.2.9", "v0.2.10",
    ] {
        assert!(
            names.iter().any(|n| n == tag),
            "no fixture for {tag}: {names:?}"
        );
    }
}

#[test]
fn state_from_every_older_tag_is_upgraded_to_hybrid() {
    for tag in tags() {
        let name = tag.file_name().unwrap().to_string_lossy().into_owned();
        let config = Scratch::new("upgrade-config");
        write_config(&config);
        let key_path = config.path().join("state.key");
        let state = Scratch::new("upgrade-state");
        copy_tree(&tag.join("state"), state.path());
        // 0.2.x wrote plaintext and had no key: the operator mints a hybrid one
        // (`age-keygen -pq`, as the README says), and the same `Reseal` seals it all.
        let plaintext = !tag.join("state.key").exists();
        if plaintext {
            assert!(
                any_plaintext(state.path()).is_some(),
                "{name}: the fixture is plaintext"
            );
            assert!(!any_x25519(state.path()), "{name}");
        } else {
            std::fs::copy(tag.join("state.key"), &key_path).unwrap();
            #[cfg(unix)]
            set_mode(&key_path, 0o600);
            assert!(any_x25519(state.path()), "{name}: the fixture is X25519");
        }

        let old = if plaintext {
            key(config.path())
        } else {
            StateKey::load(&key_path).unwrap_or_else(|e| panic!("{name}: {}", e.0))
        };
        assert_eq!(old.is_post_quantum(), plaintext, "{name}");
        let refused = match Host::open(config.path(), state.path(), &old) {
            Ok(_) => panic!("{name}: a plain open of an older release's state succeeded"),
            Err(e) => e.0,
        };
        assert!(refused.contains("`Migration::Reseal`"), "{name}: {refused}");

        let host = Host::open_with(config.path(), state.path(), &old, Migration::Reseal)
            .unwrap_or_else(|e| panic!("{name}: the upgrade: {}", e.0));
        drop(host);
        let key = StateKey::load(&key_path).unwrap();
        assert!(key.is_post_quantum(), "{name}");
        assert!(!any_x25519(state.path()), "{name}: X25519 left behind");
        let left = any_plaintext(state.path());
        assert!(left.is_none(), "{name}: plaintext left behind: {left:?}");
        // A key file was rewritten, and its copy kept, only when there was an X25519 one; and
        // plaintext is never copied (a copy would keep it in the clear).
        assert_eq!(
            config.path().join("state.key.before-hybrid").exists(),
            !plaintext,
            "{name}: the key file's copy"
        );
        if plaintext {
            assert!(
                files(state.path()).iter().all(|f| !f
                    .strip_prefix(state.path())
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(ikigai_layers::at_rest::BACKUP_PREFIX)),
                "{name}: plaintext copied"
            );
        }

        // A plain open now, and everything the old release wrote reads back.
        let host = Host::open(config.path(), state.path(), &key)
            .unwrap_or_else(|e| panic!("{name}: reopen: {}", e.0));
        let kernel = kernel_over(&host);
        let root = Capability::root();
        let entries = source(&kernel, "urn:layer:talk:entries", &[], &root);
        assert!(
            entries.contains(BODY) && entries.contains("second"),
            "{name}: {entries}"
        );
        let pending = source(&kernel, TUPLES, &[("as", "text/turtle")], &root);
        assert!(pending.contains(&offer_iri("b")), "{name}: {pending}");
        let taken = source(
            &kernel,
            TUPLES,
            &[("state", "taken"), ("tuple", &offer_iri("a"))],
            &root,
        );
        assert!(taken.contains(TITLE), "{name}: {taken}");
        let feed = source(&kernel, "urn:layer:talk:feed", &[("after", "0")], &root);
        assert_eq!(feed.lines().count(), 2, "{name}: {feed}");
        // And it writes on: the next entry is the third.
        let third = say(&kernel, "talk", &participant("bobby"), &message("third")).unwrap();
        assert_eq!(
            ikigai_layers::id::seq_of(third.rsplit(':').next().unwrap()),
            Some(3),
            "{name}"
        );
        assert!(!any_x25519(state.path()), "{name}: wrote X25519");
    }
}
