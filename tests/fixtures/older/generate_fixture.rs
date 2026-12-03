//! The fixture generator for `tests/upgrade.rs`, run INSIDE a published release of this crate
//! (never part of this crate's own test build): `generate.sh` downloads the release's `.crate`
//! from crates.io, copies this file into its `tests/`, and runs it with that release's own
//! `tests/common` helpers, so the state below is what that release wrote. Every helper named
//! here exists, with the same meaning, in every tag from v0.3.0 on.
#![cfg(feature = "host")]

mod common;

use std::path::Path;

use common::*;

/// What the upgrade test reads back after the migration: never on disk in the clear.
const BODY: &str = "canary-body-2011";
const TITLE: &str = "Task canary";

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        // The lock holds a pid: not state.
        if name == "host.lock" {
            continue;
        }
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&entry.path(), &to.join(&name));
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

#[test]
fn generate() {
    let dest = std::path::PathBuf::from(std::env::var("FIXTURE_OUT").expect("FIXTURE_OUT"));
    let f = fixture();
    say(&f.kernel, "talk", &participant("bobby"), &message(BODY)).unwrap();
    say(&f.kernel, "talk", &participant("brian"), &message("second")).unwrap();
    let a = offer("a").replace("Task a", TITLE);
    out(&f.kernel, &gonk(), &a).unwrap();
    out(&f.kernel, &gonk(), &offer("b")).unwrap();
    take(&f.kernel, &bobby_gonk(), &offer_iri("a")).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    // Releases before 0.3.0 wrote plaintext and had no key: their fixture has none.
    let key = f.config.path().join("state.key");
    if key.exists() {
        std::fs::copy(key, dest.join("state.key")).unwrap();
    }
    copy_tree(f.state.path(), &dest.join("state"));
}
