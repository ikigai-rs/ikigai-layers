//! Runtime writes and the on-disk recovery protocol (ledger #4308).
#![cfg(feature = "host")]

mod common;
use common::*;

use futures::executor::block_on;
use ikigai_layers::{config::revision, grants::derive, Host};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.insert(path.clone(), vec![]);
            files.extend(tree(&path));
        } else {
            files.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    files
}

#[test]
fn open_discards_an_unfinished_manifest() {
    for partial in [None, Some("[")] {
        let mut f = fixture();
        let before = tree(f.config.path());
        f.config.write(".change/files/layers/talk.toml", "broken");
        if let Some(text) = partial {
            f.config.write(".change/manifest.tmp", text);
        }
        f.reopen();
        assert_eq!(tree(f.config.path()), before);
    }
}

#[test]
fn each_refusal_leaves_the_whole_tree_untouched() {
    let f = fixture();
    let dir = f.config.path();
    derive(dir).unwrap().1.write(dir).unwrap();
    let before = tree(dir);
    let rev = revision(dir).unwrap();
    let talk = fs::read_to_string(dir.join("layers/talk.toml")).unwrap();
    let private = talk.split("shared").next().unwrap();
    let broken = SHAPES.replace("sh:maxLength 4000", "sh:maxLength \"long\"");
    let context = r#"{ "@context": { "created": "http://purl.org/dc/terms/date" } }"#;
    for (file, value, reason) in [
        ("layers/talk.toml", private, "declares no `shared`"),
        ("layers/msg.shapes.ttl", &broken, "cannot compile"),
        ("layers/msg.context.jsonld", context, "`created`"),
        (
            "enrollment.toml",
            "bobby = 'oops'",
            "not a SHA-256 fingerprint",
        ),
    ] {
        let writes = [
            ("collabs/bobby.toml", &format!("# edit\n{BOBBY_TOML}")[..]),
            (file, value),
        ];
        let e = block_on(f.host.apply_change(&rev, &writes)).unwrap_err();
        assert!(e.0.contains(reason), "{e}");
        assert_eq!(tree(dir), before);
    }
    let stale = "0".repeat(64);
    let e = block_on(f.host.apply_change(&stale, &[("enrollment.toml", "")])).unwrap_err();
    assert!(
        e.0.contains(&stale) && e.0.contains(&rev) && e.0.contains("stale"),
        "{e}"
    );
    assert_eq!(tree(dir), before);
}

#[test]
fn a_hand_edit_is_not_a_new_baseline_even_with_its_revision() {
    let f = fixture();
    let dir = f.config.path();
    f.config.remove("layers/notes.toml");
    f.config.write("collabs/extra.toml", "broken");
    f.config.write("participants.ttl", "");
    let before = tree(dir);
    let e = block_on(
        f.host
            .apply_change(&revision(dir).unwrap(), &[("enrollment.toml", "")]),
    )
    .unwrap_err();
    for name in [
        "layers/notes.toml",
        "collabs/extra.toml",
        "participants.ttl",
        "Reload",
    ] {
        assert!(e.0.contains(name), "{e}");
    }
    assert_eq!(tree(dir), before);
}

#[test]
fn a_batch_advances_the_revision_and_installs_the_derived_pair() {
    let mut f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let talk = fs::read_to_string(dir.join("layers/talk.toml"))
        .unwrap()
        .replace("Talk", "Room");
    #[cfg(unix)]
    set_mode(&dir.join("layers/talk.toml"), 0o640);
    let result = block_on(f.host.apply_change(
        &rev,
        &[("layers/talk.toml", &talk), ("enrollment.toml", "")],
    ))
    .unwrap();
    assert!(result.restart_needed);
    assert_ne!(result.revision, rev);
    assert_eq!(result.revision, revision(dir).unwrap());
    assert!(derive(dir).unwrap().1.is_written(dir));
    assert!(!dir.join(".change").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (file, mode) in [("layers/talk.toml", 0o640), ("clients.json", 0o600)] {
            assert_eq!(
                fs::metadata(dir.join(file)).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
    }
    let result = block_on(
        f.host
            .apply_change(&result.revision, &[("enrollment.toml", ENROLLMENT_TOML)]),
    )
    .unwrap();
    assert!(!result.restart_needed);
    assert_eq!(result.revision, revision(dir).unwrap());
    assert!(derive(dir).unwrap().1.is_written(dir));
    f.reopen();
    assert!(!f.config.path().join(".change").exists());
}

#[test]
fn only_configuration_inputs_are_writable() {
    let f = fixture();
    let dir = f.config.path();
    let before = tree(dir);
    for file in [
        "../escape",
        "layers/../state.key",
        "state.key",
        "layers.toml",
        "grants.json",
        "clients.json",
        "entitlements.toml",
        "layers/unused.key",
    ] {
        assert!(
            block_on(f.host.apply_change(&revision(dir).unwrap(), &[(file, "")])).is_err(),
            "{file}"
        );
        assert_eq!(tree(dir), before);
    }
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_refused_before_writing_or_discarding() {
    use std::os::unix::fs::symlink;
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let outside = Scratch::new("outside");
    outside.write("untouched", "private");
    for link in ["layers/link", ".change", ".change/files/link"] {
        let path = dir.join(link);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(outside.path(), &path).unwrap();
        let e = if link.starts_with(".change") {
            Host::open(dir, outside.path().join("state"), &key(dir))
                .err()
                .unwrap()
        } else {
            block_on(f.host.apply_change(&rev, &[("enrollment.toml", "")])).unwrap_err()
        };
        assert!(e.0.contains("symbolic link"), "{e}");
        assert!(path.is_symlink());
        assert_eq!(
            fs::read_to_string(outside.path().join("untouched")).unwrap(),
            "private"
        );
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_read_only_host_never_creates_a_journal() {
    let mut f = fixture();
    for _ in 0..2 {
        assert!(!f.config.path().join(".change").exists());
        f.reopen();
    }
}

#[test]
fn open_finishes_every_prefix_of_the_rename_list() {
    use sha2::{Digest, Sha256};

    // Simulate a process stop after manifest publication, between each rename,
    // and after the last rename but before removing the journal. Neither the new
    // document nor the definition naming it is useful alone.
    for completed in 0..=4 {
        let mut f = fixture();
        let dir = f.config.path();
        let talk = fs::read_to_string(dir.join("layers/talk.toml"))
            .unwrap()
            .replace("msg.shapes.ttl", "room.shapes.ttl");
        let (_, enrollment) = derive(dir).unwrap();
        let files = [
            ("layers/talk.toml", talk),
            ("layers/room.shapes.ttl", SHAPES.to_string()),
            ("grants.json", enrollment.grants_json()),
            ("clients.json", enrollment.clients_json()),
        ];
        let manifest: Vec<_> = files
            .iter()
            .map(|(name, body)| (*name, <[u8; 32]>::from(Sha256::digest(body))))
            .collect();
        for (name, body) in &files {
            f.config.write(&format!(".change/files/{name}"), body);
        }
        f.config.write(
            ".change/manifest",
            &serde_json::to_string(&manifest).unwrap(),
        );
        for (name, _) in files.iter().take(completed) {
            fs::rename(dir.join(".change/files").join(name), dir.join(name)).unwrap();
        }
        f.reopen();
        let dir = f.config.path();
        assert!(!dir.join(".change").exists());
        for (name, body) in &files {
            assert_eq!(&fs::read_to_string(dir.join(name)).unwrap(), body);
        }
        assert!(derive(dir).unwrap().1.is_written(dir));
        block_on(
            f.host
                .apply_change(&revision(dir).unwrap(), &[("enrollment.toml", "")]),
        )
        .unwrap();
    }
}

#[test]
fn two_writers_cannot_both_spend_one_revision() {
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let (left, right) = block_on(async {
        futures::join!(
            f.host.apply_change(&rev, &[("enrollment.toml", "")]),
            f.host
                .apply_change(&rev, &[("enrollment.toml", "# second\n")])
        )
    });
    assert_ne!(left.unwrap().revision, rev);
    assert!(right.unwrap_err().0.contains("stale"));
    assert_eq!(fs::read_to_string(dir.join("enrollment.toml")).unwrap(), "");
}

#[test]
fn a_damaged_or_unsafe_manifest_cannot_install_even_the_first_file() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let dir = f.config.path();
    let state = Scratch::new("refuse-replay");
    let digest = |body: &str| <[u8; 32]>::from(Sha256::digest(body));
    f.config.write(".change/files/enrollment.toml", "");
    for other in ["participants.ttl", "../escape", "state.key"] {
        let manifest = [("enrollment.toml", digest("")), (other, digest("missing"))];
        f.config.write(
            ".change/manifest",
            &serde_json::to_string(&manifest).unwrap(),
        );
        let before = tree(dir);
        let e = Host::open(dir, state.path(), &key(dir)).err().unwrap();
        assert!(e.0.contains(other), "{e}");
        assert_eq!(tree(dir), before);
    }
}

#[test]
fn one_batch_can_define_a_layer_with_its_documents_and_mount() {
    let mut f = fixture();
    let dir = f.config.path();
    let definition = "model = 'channel'\nshapes = 'room.ttl'\ncontext = 'room.jsonld'\n";
    let collab = format!("{BOBBY_TOML}\n[[mount]]\nlayer = 'room'\nbobby = ['read']\n");
    let result = block_on(f.host.apply_change(
        &revision(dir).unwrap(),
        &[
            ("layers/room.toml", definition),
            ("layers/room.ttl", SHAPES),
            ("layers/room.jsonld", CONTEXT),
            ("collabs/bobby.toml", &collab),
        ],
    ))
    .unwrap();
    assert!(result.restart_needed);
    assert_eq!(revision(dir).unwrap(), result.revision);
    assert!(derive(dir).unwrap().1.is_written(dir));
    assert!(f.host.layer("room").is_none());
    f.reopen();
    assert!(f.host.layer("room").is_some());
}
