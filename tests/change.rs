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
    outside.write("enrollment", ENROLLMENT_TOML);
    for link in ["enrollment.toml", ".change", ".change/files/link"] {
        if link == "enrollment.toml" {
            fs::remove_file(dir.join(link)).unwrap();
        }
        let path = dir.join(link);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(
            if link == "enrollment.toml" {
                outside.path().join("enrollment")
            } else {
                outside.path().to_path_buf()
            },
            &path,
        )
        .unwrap();
        let e = if link.starts_with(".change") {
            Host::open(dir, outside.path().join("state"), &key(dir))
                .err()
                .unwrap()
        } else {
            block_on(f.host.apply_change(&rev, &[("enrollment.toml", "")])).unwrap_err()
        };
        assert!(e.0.contains("symbolic link"), "{e}");
        if link == "enrollment.toml" {
            assert!(e.0.contains("rename") && e.0.contains("replace"), "{e}");
        }
        assert!(path.is_symlink());
        assert_eq!(
            fs::read_to_string(outside.path().join("untouched")).unwrap(),
            "private"
        );
        fs::remove_file(path).unwrap();
        if link == "enrollment.toml" {
            f.config.write(link, ENROLLMENT_TOML);
        }
    }
}

#[test]
fn a_read_only_host_never_creates_a_journal() {
    let mut f = fixture();
    for _ in 0..2 {
        assert!(!f.config.path().join(".change").exists());
        assert!(!f.config.path().join(".configuration.lock").exists());
        f.reopen();
    }
}

#[test]
fn open_finishes_every_prefix_of_the_rename_list() {
    use sha2::{Digest, Sha256};

    // Simulate a process stop after manifest publication, between each rename,
    // and after the last rename but before removing the journal. Neither the new
    // document nor the definition naming it is useful alone.
    for completed in 0..=2 {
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
        let manifest_files: Vec<_> = files.iter().take(2).map(|(name, body)| {
            let old = fs::read(dir.join(name)).ok().map(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)));
            serde_json::json!({"name": name, "old": old, "new": <[u8; 32]>::from(Sha256::digest(body))})
        }).collect();
        let manifest =
            serde_json::json!({"revision": revision(dir).unwrap(), "files": manifest_files});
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
        let manifest = serde_json::json!({"revision": revision(dir).unwrap(), "files": [
            {"name": "enrollment.toml", "old": digest(ENROLLMENT_TOML), "new": digest("")},
            {"name": other, "old": null, "new": digest("missing")}
        ]});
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

#[cfg(unix)]
#[test]
fn unrelated_symlinks_do_not_prevent_open_or_writes() {
    use std::os::unix::fs::symlink;
    let mut f = fixture();
    let dir = f.config.path();
    symlink("missing", dir.join("config.toml")).unwrap();
    symlink("missing", dir.join("layers/unrelated")).unwrap();
    f.reopen();
    block_on(f.host.apply_change(
        &revision(f.config.path()).unwrap(),
        &[("enrollment.toml", "")],
    ))
    .unwrap();
}

#[test]
fn newly_committed_layer_can_be_checked_before_restart() {
    let f = fixture();
    let dir = f.config.path();
    let definition = "model = 'channel'\nshapes = 'room.ttl'\ncontext = 'room.jsonld'\n";
    let collab = format!("{BOBBY_TOML}\n[[mount]]\nlayer = 'room'\nbobby = ['read']\n");
    block_on(f.host.apply_change(
        &revision(dir).unwrap(),
        &[
            ("layers/room.toml", definition),
            ("layers/room.ttl", SHAPES),
            ("layers/room.jsonld", CONTEXT),
            ("collabs/bobby.toml", &collab),
        ],
    ))
    .unwrap();
    f.host.collabs().unwrap();
}

#[cfg(unix)]
#[test]
fn derived_files_get_generator_permissions_after_replacement() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let dir = f.config.path();
    derive(dir).unwrap().1.write(dir).unwrap();
    set_mode(&dir.join("grants.json"), 0o644);
    set_mode(&dir.join("clients.json"), 0o644);
    block_on(
        f.host
            .apply_change(&revision(dir).unwrap(), &[("enrollment.toml", "")]),
    )
    .unwrap();
    for name in ["grants.json", "clients.json"] {
        assert_eq!(
            fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn recovery_does_not_overwrite_a_newer_edit() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let dir = f.config.path();
    let original = fs::read(dir.join("enrollment.toml")).unwrap();
    let desired = "# journal\n";
    let newer = "# newer edit\n";
    let manifest = serde_json::json!({"revision": revision(dir).unwrap(), "files": [{"name": "enrollment.toml", "old": <[u8; 32]>::from(Sha256::digest(original)), "new": <[u8; 32]>::from(Sha256::digest(desired))}]});
    f.config.write(".change/files/enrollment.toml", desired);
    f.config.write(".change/manifest", &manifest.to_string());
    f.config.write("enrollment.toml", newer);
    let state = Scratch::new("newer-replay");
    let e = Host::open(dir, state.path(), &key(dir)).err().unwrap();
    assert!(
        e.0.contains("enrollment.toml") && e.0.contains("remove .change") && e.0.contains("put"),
        "{e}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("enrollment.toml")).unwrap(),
        newer
    );
}

#[test]
fn two_hosts_can_open_the_same_configuration_at_once() {
    let f = fixture();
    let dir = f.config.path();
    let state1 = Scratch::new("open-one");
    let state2 = Scratch::new("open-two");
    let key = key(dir);
    for _ in 0..20 {
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                barrier.wait();
                Host::open(dir, state1.path(), &key)
            });
            let b = scope.spawn(|| {
                barrier.wait();
                Host::open(dir, state2.path(), &key)
            });
            a.join().unwrap().unwrap();
            b.join().unwrap().unwrap();
        });
    }
}

#[cfg(unix)]
#[test]
fn unwritable_target_directory_refuses_before_publication() {
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let collab = format!("# changed\n{BOBBY_TOML}");
    set_mode(&dir.join("collabs"), 0o555);
    let result = block_on(
        f.host
            .apply_change(&rev, &[("collabs/bobby.toml", &collab)]),
    );
    assert!(result.is_err());
    assert!(
        !dir.join(".change").exists(),
        "a refusal must not leave a published journal"
    );
    let state = Scratch::new("open-after-refusal");
    Host::open(dir, state.path(), &key(dir)).unwrap();
    set_mode(&dir.join("collabs"), 0o700);
}

#[test]
fn staged_refusals_name_the_configuration_files() {
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let definition = fs::read_to_string(dir.join("layers/talk.toml"))
        .unwrap()
        .replace("msg.shapes.ttl", "missing.shapes.ttl");
    let e = block_on(
        f.host
            .apply_change(&rev, &[("layers/talk.toml", &definition)]),
    )
    .unwrap_err();
    assert!(
        e.0.contains("missing.shapes.ttl") && e.0.contains("same batch"),
        "{e}"
    );
    assert!(!e.0.contains(".change/"), "{e}");
}

#[cfg(unix)]
#[test]
fn crash_writer_child() {
    let Some(dir) = std::env::var_os("LAYERS_CRASH_CONFIG") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let state = PathBuf::from(std::env::var_os("LAYERS_CRASH_STATE").unwrap());
    let marker = PathBuf::from(std::env::var_os("LAYERS_CRASH_READY").unwrap());
    let host = Host::open(&dir, &state, &key(&dir)).unwrap();
    fs::write(marker, "ready").unwrap();
    for n in 0..1000 {
        let body = format!("{ENROLLMENT_TOML}\n# crash iteration {n}\n");
        let rev = revision(&dir).unwrap();
        block_on(host.apply_change(&rev, &[("enrollment.toml", &body)])).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn killed_writers_reopen_to_a_whole_configuration() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let f = fixture();
    let dir = f.config.path();
    derive(dir).unwrap().1.write(dir).unwrap();
    let scratch = Scratch::new("crash-writers");
    for n in 0..12 {
        let marker = scratch.path().join(format!("ready-{n}"));
        let state = scratch.path().join(format!("writer-{n}"));
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_writer_child", "--nocapture"])
            .env("LAYERS_CRASH_CONFIG", dir)
            .env("LAYERS_CRASH_STATE", &state)
            .env("LAYERS_CRASH_READY", &marker)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() {
            assert!(
                Instant::now() < deadline && child.try_wait().unwrap().is_none(),
                "writer did not start"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(n * 9));
        child.kill().unwrap();
        child.wait().unwrap();
        let reopened =
            Host::open(dir, scratch.path().join(format!("reader-{n}")), &key(dir)).unwrap();
        let text = fs::read_to_string(dir.join("enrollment.toml")).unwrap();
        assert!(text.starts_with(ENROLLMENT_TOML));
        assert!(derive(dir).unwrap().1.is_written(dir));
        assert!(!dir.join(".change").exists());
        drop(reopened);
    }
}

#[test]
fn a_file_outside_the_revision_is_not_overwritten() {
    let f = fixture();
    let dir = f.config.path();
    f.config.write("layers/unused.ttl", "keep this");
    let rev = revision(dir).unwrap();
    let definition = fs::read_to_string(dir.join("layers/talk.toml"))
        .unwrap()
        .replace("msg.shapes.ttl", "unused.ttl");
    let e = block_on(f.host.apply_change(
        &rev,
        &[
            ("layers/talk.toml", &definition),
            ("layers/unused.ttl", SHAPES),
        ],
    ))
    .unwrap_err();
    assert!(e.0.contains("outside the configuration revision"), "{e}");
    assert_eq!(
        fs::read_to_string(dir.join("layers/unused.ttl")).unwrap(),
        "keep this"
    );
}

#[test]
fn a_layer_cannot_change_its_access_model() {
    let f = fixture();
    let dir = f.config.path();
    let old = fs::read_to_string(dir.join("layers/notes.toml")).unwrap();
    let changed = old.replace("channel", "tuplespace");
    let manifest = CHRIS_TOML.replace(
        "layer = \"notes\"\nchris = [\"read\", \"feed\", \"say\"]",
        "layer = \"notes\"\nchris = [\"read\", \"feed\", \"out\"]",
    );
    let e = block_on(f.host.apply_change(
        &revision(dir).unwrap(),
        &[
            ("layers/notes.toml", &changed),
            ("collabs/chris.toml", &manifest),
        ],
    ))
    .unwrap_err();
    assert!(
        e.0.contains("cannot change its model, feed, lobby or join"),
        "{e}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("layers/notes.toml")).unwrap(),
        old
    );
}

#[test]
fn recovery_rejects_escape_even_when_its_payload_exists() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let dir = f.config.path();
    f.config.write(".change/escape", "payload");
    let manifest = serde_json::json!({"revision": revision(dir).unwrap(), "files": [{"name": "../escape", "old": null, "new": <[u8; 32]>::from(Sha256::digest("payload"))}]});
    f.config.write(".change/manifest", &manifest.to_string());
    let state = Scratch::new("unsafe-escape");
    let e = Host::open(dir, state.path(), &key(dir)).err().unwrap();
    assert!(e.0.contains("../escape"), "{e}");
    assert!(!dir.parent().unwrap().join("escape").exists());
}

#[cfg(unix)]
#[test]
fn open_accepts_existing_linked_configuration_inputs() {
    use std::os::unix::fs::symlink;
    for name in ["state.key", "participants.ttl", "layers"] {
        let mut f = fixture();
        let dir = f.config.path();
        let source = dir.join(name);
        let saved = dir.join(format!("saved-{name}"));
        fs::rename(&source, &saved).unwrap();
        symlink(&saved, &source).unwrap();
        symlink("participants.ttl", dir.join(".#participants.ttl")).unwrap();
        f.reopen();
    }
}

#[test]
fn a_missing_configuration_directory_opens_an_empty_host() {
    let home = Scratch::new("missing-config");
    let state = Scratch::new("missing-config-state");
    let identity = key(home.path());
    let missing = home.path().join("not-created");
    let host = Host::open(&missing, state.path(), &identity).unwrap();
    assert!(host.layer("talk").is_none());
    assert!(!missing.exists());
}

fn stage_race(target: &str) {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};
    let config = Scratch::new("stage-race");
    write_config(&config);
    let state = Scratch::new("stage-race-state");
    let large = format!("{SHAPES}\n# {}\n", "x".repeat(16 * 1024 * 1024));
    config.write("layers/msg.shapes.ttl", &large);
    let dir = config.path();
    let host = Host::open(dir, state.path(), &key(dir)).unwrap();
    let rev = revision(dir).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let target = target.to_string();
    let target_for_thread = target.clone();
    let worker = std::thread::spawn(move || {
        let result = if target_for_thread == "enrollment.toml" {
            block_on(host.apply_change(&rev, &[("enrollment.toml", "# proposed\n")]))
        } else {
            block_on(host.apply_change(&rev, &[("enrollment.toml", ENROLLMENT_TOML)]))
        };
        finished.store(true, Ordering::SeqCst);
        result
    });
    let marker = dir.join(".change/files/layers/msg.shapes.ttl");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !marker.exists() {
        assert!(
            !done.load(Ordering::SeqCst) && Instant::now() < deadline,
            "writer finished before staging could be observed"
        );
        std::thread::yield_now();
    }
    let path = dir.join(&target);
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\n# outside edit\n");
    fs::write(&path, bytes).unwrap();
    let e = worker.join().unwrap().unwrap_err();
    if target == "participants.ttl" {
        assert!(e.0.contains("changed while staging"), "{e}");
    } else {
        assert!(
            e.0.contains("changed on disk") && e.0.contains("enrollment.toml"),
            "{e}"
        );
    }
    assert!(!dir.join(".change").exists());
}

#[test]
fn staging_checks_each_copied_digest() {
    stage_race("participants.ttl");
}

#[test]
fn the_second_disk_check_refuses_a_target_edited_during_staging() {
    stage_race("enrollment.toml");
}

#[cfg(unix)]
#[test]
fn another_writer_holding_the_configuration_lock_is_reported() {
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let lock = fs::File::open(dir).unwrap();
    lock.try_lock().unwrap();
    let before = tree(dir);
    let e = block_on(f.host.apply_change(&rev, &[("enrollment.toml", "")])).unwrap_err();
    assert!(
        e.0.contains("another program is writing") && e.0.contains("Trying again is safe"),
        "{e}"
    );
    assert_eq!(tree(dir), before);
}

#[test]
fn a_running_writer_refuses_a_conflicting_published_change() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let original = fs::read(dir.join("enrollment.toml")).unwrap();
    let desired = "# journal\n";
    let newer = "# newer edit\n";
    let manifest = serde_json::json!({"revision": rev, "files": [{"name": "enrollment.toml", "old": <[u8; 32]>::from(Sha256::digest(original)), "new": <[u8; 32]>::from(Sha256::digest(desired))}]});
    f.config.write(".change/files/enrollment.toml", desired);
    f.config.write(".change/manifest", &manifest.to_string());
    f.config.write("enrollment.toml", newer);
    let e = block_on(
        f.host
            .apply_change(&rev, &[("participants.ttl", &participants_ttl())]),
    )
    .unwrap_err();
    assert!(
        e.0.contains("enrollment.toml") && e.0.contains("remove .change"),
        "{e}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("enrollment.toml")).unwrap(),
        newer
    );
}

#[test]
fn recovery_checks_every_target_before_any_rename_and_derives_the_pair() {
    use sha2::{Digest, Sha256};
    let mut f = fixture();
    let dir = f.config.path();
    let old_participants = fs::read(dir.join("participants.ttl")).unwrap();
    let old_enrollment = fs::read(dir.join("enrollment.toml")).unwrap();
    let new_participants = format!("{}\n# journal\n", participants_ttl());
    let new_enrollment = format!("{ENROLLMENT_TOML}\n# journal\n");
    let newer = format!("{ENROLLMENT_TOML}\n# newer\n");
    let digest = |value: &[u8]| <[u8; 32]>::from(Sha256::digest(value));
    let manifest = serde_json::json!({"revision": revision(dir).unwrap(), "files": [
        {"name": "participants.ttl", "old": digest(&old_participants), "new": digest(new_participants.as_bytes())},
        {"name": "enrollment.toml", "old": digest(&old_enrollment), "new": digest(new_enrollment.as_bytes())}
    ]});
    f.config
        .write(".change/files/participants.ttl", &new_participants);
    f.config
        .write(".change/files/enrollment.toml", &new_enrollment);
    f.config.write(
        ".change/files/grants.json",
        "journal must not supply grants",
    );
    f.config.write(
        ".change/files/clients.json",
        "journal must not supply clients",
    );
    f.config.write(".change/manifest", &manifest.to_string());
    f.config.write("enrollment.toml", &newer);
    fs::remove_file(dir.join(".change/files/participants.ttl")).unwrap();
    let state = Scratch::new("conflicting-targets");
    let e = Host::open(dir, state.path(), &key(dir)).err().unwrap();
    assert!(e.0.contains("enrollment.toml"), "{e}");
    assert_eq!(
        fs::read(dir.join("participants.ttl")).unwrap(),
        old_participants
    );
    assert_eq!(
        fs::read_to_string(dir.join("enrollment.toml")).unwrap(),
        newer
    );
    fs::write(dir.join("enrollment.toml"), old_enrollment).unwrap();
    f.config
        .write(".change/files/participants.ttl", &new_participants);
    f.reopen();
    assert_eq!(
        fs::read_to_string(f.config.path().join("participants.ttl")).unwrap(),
        new_participants
    );
    assert!(derive(f.config.path())
        .unwrap()
        .1
        .is_written(f.config.path()));
}

#[test]
fn grants_and_setup_refuse_a_conflicting_published_change() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let dir = f.config.path();
    let rev = revision(dir).unwrap();
    let old = fs::read(dir.join("enrollment.toml")).unwrap();
    let desired = format!("{ENROLLMENT_TOML}\n# journal\n");
    let newer = format!("{ENROLLMENT_TOML}\n# newer\n");
    let manifest = serde_json::json!({"revision": rev, "files": [{"name": "enrollment.toml", "old": <[u8; 32]>::from(Sha256::digest(old)), "new": <[u8; 32]>::from(Sha256::digest(&desired))}]});
    f.config.write(".change/files/enrollment.toml", &desired);
    f.config.write(".change/manifest", &manifest.to_string());
    f.config.write("enrollment.toml", &newer);
    let before = tree(dir);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ikigai-layers"))
        .arg("grants")
        .arg(dir)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("enrollment.toml"));
    let options = ikigai_layers::onboard::setup::Options {
        config_dir: dir.to_path_buf(),
        door_dir: dir.join("unused"),
        door_name: "edge".into(),
        controller: None,
        key_input: None,
    };
    let error = ikigai_layers::onboard::setup::setup(&options).unwrap_err();
    assert!(
        error.contains("enrollment.toml") && error.contains("remove .change"),
        "{error}"
    );
    assert_eq!(tree(dir), before);
}

#[cfg(unix)]
#[test]
fn a_linked_journal_payload_is_named_as_its_configuration_file() {
    use std::os::unix::fs::symlink;
    let f = fixture();
    let dir = f.config.path();
    fs::create_dir_all(dir.join(".change/files")).unwrap();
    symlink(
        dir.join("enrollment.toml"),
        dir.join(".change/files/enrollment.toml"),
    )
    .unwrap();
    let state = Scratch::new("linked-payload");
    let e = Host::open(dir, state.path(), &key(dir)).err().unwrap();
    assert!(
        e.0.contains("enrollment.toml") && e.0.contains("symbolic link"),
        "{e}"
    );
    assert!(!e.0.contains(".change/"), "{e}");
}

#[cfg(unix)]
#[test]
fn a_configuration_directory_reached_through_a_link_takes_a_write() {
    let config = Scratch::new("change-linked-home");
    write_config(&config);
    let key = key(config.path());
    let place = Scratch::new("change-linked-place");
    let home = place.path().join("home");
    std::os::unix::fs::symlink(config.path(), &home).unwrap();
    let state = Scratch::new("change-linked-state");
    let host = Host::open(&home, state.path(), &key).unwrap();
    block_on(host.apply_change(&revision(&home).unwrap(), &[("enrollment.toml", "")])).unwrap();
    assert!(home.is_symlink());
    assert_eq!(
        fs::read_to_string(config.path().join("enrollment.toml")).unwrap(),
        ""
    );
}

#[test]
fn a_damaged_pending_change_says_how_to_go_on() {
    for (manifest, says) in [
        ("{", "cannot read the pending configuration change"),
        (
            r#"{"revision": "x", "files": [{"name": "collabs/new.toml", "old": null, "new": [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}]}"#,
            "collabs/new.toml are missing or damaged",
        ),
    ] {
        let config = Scratch::new("change-damaged");
        write_config(&config);
        let key = key(config.path());
        config.write(".change/manifest", manifest);
        let state = Scratch::new("change-damaged-state");
        let open = || Host::open(config.path(), state.path(), &key).map(|_| ());
        let refusal = open().unwrap_err().0;
        assert!(
            refusal.contains(says) && refusal.contains("remove .change and reopen"),
            "{refusal}"
        );
        fs::remove_dir_all(config.path().join(".change")).unwrap();
        open().unwrap();
    }
}
