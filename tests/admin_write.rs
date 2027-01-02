//! A collaboration's manifest and its mounts, written while the host runs (ledger #4309):
//! Sink on `urn:layers:collab:name:{collab}`, Sink and Delete on its
//! `:mount:layer:{layer}`, each under `urn:cap:layers:admin:collab:name:{collab}` and
//! `if=<revision>`, through the host's staged check.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use common::*;
use ikigai_core::{Capability, Error, Verb};
use ikigai_layers::config::{admin_collab_cap, revision, CAP_ADMIN_READ};
use ikigai_layers::grants::{generate, load_fingerprints};
use ikigai_layers::Config;

const CHRIS_NOTES: &str = "urn:layers:collab:name:chris:mount:layer:notes";
const BOBBY_TASKS: &str = "urn:layers:collab:name:bobby:mount:layer:tasks-bobby";

/// Exactly the narrow grant: writing one collaboration, and nothing else.
fn writer(collab: &str) -> Capability {
    cap(&participant("brian"), &[&admin_collab_cap(collab)])
}

fn rev(f: &Fixture) -> String {
    revision(f.config.path()).expect("the revision")
}

fn write(
    f: &Fixture,
    verb: Verb,
    iri: &str,
    args: &[(&str, &str)],
    capability: &Capability,
) -> Result<String, Error> {
    issue(&f.kernel, verb, iri, args, capability).map(|r| text(&r))
}

fn file(f: &Fixture, name: &str) -> String {
    std::fs::read_to_string(f.config.path().join(name)).unwrap_or_default()
}

/// grants.json as the host wrote it, or, before its first write, as the generator derives it.
fn grants(f: &Fixture) -> serde_json::Value {
    let written = file(f, "grants.json");
    if !written.is_empty() {
        return serde_json::from_str(&written).expect("grants.json");
    }
    let config = Config::load(f.config.path()).unwrap();
    let fingerprints = load_fingerprints(f.config.path(), &config).unwrap();
    serde_json::from_str(&generate(&config, &fingerprints).unwrap().grants_json()).unwrap()
}

fn clients(f: &Fixture) -> String {
    file(f, "clients.json")
}

/// The capability a door mints for `slug` from grants.json as it is on disk now.
fn minted(f: &Fixture, slug: &str) -> Capability {
    let grants = grants(f);
    let scopes: Vec<&str> = grants[slug]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
        .unwrap_or_default();
    cap(&participant(slug), &scopes)
}

fn say_as(f: &Fixture, capability: &Capability, layer: &str) -> Result<String, Error> {
    write(
        f,
        Verb::Sink,
        &format!("urn:layer:{layer}:say"),
        &[("content", &message("hello"))],
        capability,
    )
}

/// Every configuration file, to show a refused write changed none of them.
fn files(f: &Fixture) -> Vec<(String, String)> {
    [
        "collabs/bobby.toml",
        "collabs/chris.toml",
        "grants.json",
        "clients.json",
        "participants.ttl",
    ]
    .iter()
    .map(|name| (name.to_string(), file(f, name)))
    .collect()
}

#[test]
fn the_admin_table_gives_one_collaboration_to_its_named_participants() {
    let f = fixture();
    let dir = f.config.path();
    f.config.write(
        "layers.toml",
        "[admin]\nread = [\"brian\"]\ncollab = { \"bobby\" = [\"brian\"], \"chris\" = [\"chris\"] }\n",
    );
    let config = Config::load(dir).expect("the [admin] collab key");
    let fingerprints = load_fingerprints(dir, &config).unwrap();
    let e = generate(&config, &fingerprints).unwrap();
    assert!(
        e.grants["brian"].contains(&admin_collab_cap("bobby")),
        "{e:?}"
    );
    assert!(e.grants["brian"].contains(&CAP_ADMIN_READ.to_string()));
    assert!(!e.grants["brian"].contains(&admin_collab_cap("chris")));
    assert!(e.grants["chris"].contains(&admin_collab_cap("chris")));
    // It is the only administrative capability chris holds, and adds no layer verb.
    let admin: Vec<&String> = e.grants["chris"]
        .iter()
        .filter(|s| s.starts_with("urn:cap:layers:admin:"))
        .collect();
    assert_eq!(admin, [&admin_collab_cap("chris")]);
    f.config.write("layers.toml", "");
    let plain = generate(&Config::load(dir).unwrap(), &fingerprints).unwrap();
    assert_eq!(plain.grants["chris"].len() + 1, e.grants["chris"].len());

    for (table, says) in [
        ("collab = { \"nope\" = [\"brian\"] }", "no collaboration"),
        ("collab = { \"bobby\" = [\"zed\"] }", "no participant"),
        ("collab = [\"brian\"]", "is a table"),
        (
            "collab = { \"bobby\" = \"brian\" }",
            "list of participant names",
        ),
        (
            "collab = { \"bobby\" = [\"brian\", 3] }",
            "list of participant names",
        ),
    ] {
        f.config
            .write("layers.toml", &format!("[admin]\n{table}\n"));
        let refused = Config::load(dir).unwrap_err();
        assert!(refused.0.contains(says), "{table}: {refused}");
    }
    // Without the key, as before.
    f.config
        .write("layers.toml", "[admin]\nread = [\"brian\"]\n");
    Config::load(dir).expect("read alone");
}

#[test]
fn a_joined_identity_never_writes_a_collaboration() {
    let f = fixture();
    let fp = "6f1c00000000000000000000000000000000000000000000000000000000abcd";
    f.config
        .write(&format!("joined/identities/{fp}.json"), "{}");
    f.config.write(
        "layers.toml",
        &format!("[admin]\ncollab = {{ \"bobby\" = [\"urn:iki:host:layers:client:{fp}\"] }}\n"),
    );
    let refused = Config::load(f.config.path()).unwrap_err();
    assert!(refused.0.contains("joined identity"), "{refused}");
}

#[test]
fn no_manifest_grants_the_capability() {
    let f = fixture();
    let before = files(&f);
    let body = "brian = [\"admin:collab:name:chris\"]\n";
    let refused = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", body), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(
        matches!(refused, Error::InvalidArgument { .. }),
        "{refused}"
    );
    assert!(
        refused.to_string().contains("administrative capability"),
        "{refused}"
    );
    assert_eq!(files(&f), before);
}

#[test]
fn mounts_written_live_change_the_grants_and_what_a_minted_capability_may_do() {
    let f = fixture();
    // Brian reads notes alone, so he cannot say there.
    assert!(say_as(&f, &minted(&f, "brian"), "notes").is_err());

    // A verb granted.
    let answer = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[
            (
                "content",
                "chris = [\"read\", \"feed\", \"say\"]\nbrian = [\"read\", \"say\"]\n",
            ),
            ("if", &rev(&f)),
        ],
        &writer("chris"),
    )
    .unwrap();
    let revision = rev(&f);
    assert_eq!(
        answer,
        format!(
            "changed {CHRIS_NOTES}\ngrant brian added=urn:cap:layer:say:notes removed=none\n\
             revision {revision}\n"
        )
    );
    assert!(grants(&f)["brian"]
        .as_array()
        .unwrap()
        .contains(&"urn:cap:layer:say:notes".into()));
    say_as(&f, &minted(&f, "brian"), "notes").expect("brian may say on notes now");

    // A verb taken away.
    let answer = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[
            (
                "content",
                "layer = \"notes\"\nchris = [\"read\", \"feed\"]\nbrian = [\"read\", \"say\"]\n",
            ),
            ("if", &rev(&f)),
        ],
        &writer("chris"),
    )
    .unwrap();
    assert!(
        answer.contains("grant chris added=none removed=urn:cap:layer:say:notes\n"),
        "{answer}"
    );
    assert!(say_as(&f, &minted(&f, "chris"), "notes").is_err());

    // A mount removed, then added: bobby-gonk holds tasks-bobby alone, so it leaves and
    // comes back to clients.json.
    assert!(clients(&f).contains(&bobby_gonk()));
    let answer = write(
        &f,
        Verb::Delete,
        BOBBY_TASKS,
        &[("if", &rev(&f))],
        &writer("bobby"),
    )
    .unwrap();
    assert!(
        answer.starts_with(&format!("changed {BOBBY_TASKS}\n")),
        "{answer}"
    );
    assert!(!clients(&f).contains(&bobby_gonk()), "{}", clients(&f));
    assert!(grants(&f).get("bobby-gonk").is_none());
    write(
        &f,
        Verb::Sink,
        BOBBY_TASKS,
        &[
            (
                "content",
                "bobby-gonk = [\"read\", \"feed\", \"out\", \"take\"]\n",
            ),
            ("if", &rev(&f)),
        ],
        &writer("bobby"),
    )
    .unwrap();
    assert!(clients(&f).contains(&bobby_gonk()));
    assert!(grants(&f)["bobby-gonk"]
        .as_array()
        .unwrap()
        .contains(&"urn:cap:layer:out:tasks-bobby".into()));
}

#[test]
fn a_read_after_a_write_sees_the_write() {
    let f = fixture();
    let reader = cap(&participant("brian"), &[CAP_ADMIN_READ]);
    let before = source(&f.kernel, CHRIS_NOTES, &[], &reader);
    assert!(before.contains("brian = [\"read\"]"), "{before}");
    let old = source(&f.kernel, "urn:layers:revision", &[], &reader);
    write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[
            (
                "content",
                "chris = [\"read\"]\nbrian = [\"read\", \"feed\"]\n",
            ),
            ("if", &rev(&f)),
        ],
        &writer("chris"),
    )
    .unwrap();
    let after = source(&f.kernel, CHRIS_NOTES, &[], &reader);
    assert!(after.contains("brian = [\"read\", \"feed\"]"), "{after}");
    let new = source(&f.kernel, "urn:layers:revision", &[], &reader);
    assert_ne!(old, new);
    assert_eq!(new, format!("revision {}\n", rev(&f)));
    let grants = source(&f.kernel, "urn:layers:grant", &[], &reader);
    assert!(grants.contains("urn:cap:layer:feed:notes"), "{grants}");
}

#[test]
fn comments_and_the_other_mounts_survive_a_mount_write_byte_for_byte() {
    let f = fixture();
    let original = "# Bobby's collaboration\nlabel = \"Bobby\"   # shown to people\n\n\
                    # the shared room\n[[mount]]\nlayer = \"talk\"\nbobby = [\"read\", \"feed\", \"say\"]  # Bobby\n\
                    brian = [\"read\", \"feed\", \"say\"]\n\n\
                    # Bobby's own\n[[mount]]\nlayer = \"talk-bobby\"\nbobby = [\"read\", \"feed\", \"say\"]\n\n\
                    [[mount]]\nlayer = \"tasks-bobby\"\nbobby = [\"read\", \"feed\"]\n# trailing comment\n";
    // The host holds the file it opened; start from a revision that names this text.
    let mut f = f;
    f.config.write("collabs/bobby.toml", original);
    f.reopen();
    let answer = write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:bobby:mount:layer:talk-bobby",
        &[("content", "bobby = [\"read\"]\n"), ("if", &rev(&f))],
        &writer("bobby"),
    )
    .unwrap();
    assert!(answer.starts_with("changed "), "{answer}");
    let written = file(&f, "collabs/bobby.toml");
    let (head, tail) = original.split_once("# Bobby's own\n").unwrap();
    assert!(written.starts_with(head), "{written}");
    assert!(
        written.contains("# Bobby's own\n[[mount]]\nlayer = \"talk-bobby\"\nbobby = [\"read\"]\n"),
        "{written}"
    );
    let rest = tail
        .split_once("[[mount]]\nlayer = \"tasks-bobby\"")
        .unwrap()
        .1;
    assert!(written.ends_with(rest), "{written}");

    // Delete keeps the rest as it was too.
    write(
        &f,
        Verb::Delete,
        "urn:layers:collab:name:bobby:mount:layer:talk-bobby",
        &[("if", &rev(&f))],
        &writer("bobby"),
    )
    .unwrap();
    let written = file(&f, "collabs/bobby.toml");
    assert!(written.starts_with(head), "{written}");
    assert!(!written.contains("talk-bobby"), "{written}");
    assert!(written.ends_with(rest), "{written}");
}

#[test]
fn a_new_mount_is_added_after_the_others() {
    let f = fixture();
    let before = file(&f, "collabs/chris.toml");
    write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[
            (
                "content",
                "{\"chris\": [\"read\", \"feed\", \"say\"], \"brian\": [\"read\"]}",
            ),
            ("if", &rev(&f)),
        ],
        &writer("chris"),
    )
    .unwrap();
    let after = file(&f, "collabs/chris.toml");
    let kept = before.split("[[mount]]\nlayer = \"notes\"").next().unwrap();
    assert!(after.starts_with(kept), "{after}");
    assert!(after.contains("[[mount]]\nlayer = \"notes\"\n"), "{after}");
    let config = Config::load(f.config.path()).unwrap();
    let mount = &config.collabs["chris"].mounts[1];
    assert_eq!(mount.layer, "notes");
}

#[test]
fn refused_writes_are_the_hosts_own_words_and_change_no_file() {
    let f = fixture();
    let before = files(&f);
    for (iri, collab, body, says) in [
        // The isolation rule: notes is chris's alone and declares no `shared`.
        (
            "urn:layers:collab:name:bobby:mount:layer:notes",
            "bobby",
            "bobby = [\"read\"]\n",
            "notes",
        ),
        (CHRIS_NOTES, "chris", "chris = [\"shout\"]\n", "shout"),
        (CHRIS_NOTES, "chris", "zed = [\"read\"]\n", "zed"),
        (
            CHRIS_NOTES,
            "chris",
            "layer = \"talk\"\nchris = [\"read\"]\n",
            "layer",
        ),
        (CHRIS_NOTES, "chris", "chris = [\"read\"", "not TOML"),
        (CHRIS_NOTES, "chris", "{\"chris\": ", "not JSON"),
    ] {
        let refused = write(
            &f,
            Verb::Sink,
            iri,
            &[("content", body), ("if", &rev(&f))],
            &writer(collab),
        )
        .unwrap_err();
        assert!(
            matches!(refused, Error::InvalidArgument { .. }),
            "{body}: {refused}"
        );
        assert!(refused.to_string().contains(says), "{body}: {refused}");
        assert_eq!(files(&f), before, "{body}");
    }
    // The isolation refusal is the one the host's open gives.
    let refused = write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:bobby:mount:layer:notes",
        &[("content", "bobby = [\"read\"]\n"), ("if", &rev(&f))],
        &writer("bobby"),
    )
    .unwrap_err()
    .to_string();
    f.config.write(
        "collabs/bobby.toml",
        &format!("{BOBBY_TOML}\n[[mount]]\nlayer = \"notes\"\nbobby = [\"read\"]\n"),
    );
    let opened = Config::load(f.config.path()).unwrap_err().0;
    let sentence = opened.rsplit(": ").next().unwrap();
    assert!(refused.contains(sentence), "{refused}\n{opened}");
}

#[test]
fn who_may_write() {
    let f = fixture();
    let before = files(&f);
    let body = [("content", "chris = [\"read\"]\n"), ("if", "x")];
    let mut every_verb = vec![CAP_ADMIN_READ.to_string()];
    for layer in ["talk", "talk-bobby", "notes", "tasks-bobby"] {
        for verb in ["read", "feed", "say", "out", "take"] {
            every_verb.push(format!("urn:cap:layer:{verb}:{layer}"));
        }
    }
    let every_verb: Vec<&str> = every_verb.iter().map(String::as_str).collect();
    for capability in [
        cap(&participant("brian"), &[]),
        writer("bobby"),
        cap(&participant("brian"), &every_verb),
    ] {
        for verb in [Verb::Sink, Verb::Delete] {
            let refused = write(&f, verb, CHRIS_NOTES, &body, &capability).unwrap_err();
            assert!(matches!(refused, Error::Denied(_)), "{refused}");
        }
        let refused = write(
            &f,
            Verb::Sink,
            "urn:layers:collab:name:chris",
            &body,
            &capability,
        )
        .unwrap_err();
        assert!(matches!(refused, Error::Denied(_)), "{refused}");
    }
    assert_eq!(files(&f), before);
}

#[test]
fn if_is_required_and_a_stale_one_is_a_conflict() {
    let f = fixture();
    let before = files(&f);
    let refused = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", "chris = [\"read\"]\n")],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(
        matches!(refused, Error::InvalidArgument { .. }),
        "{refused}"
    );
    assert!(
        refused.to_string().contains("urn:layers:revision"),
        "{refused}"
    );
    let refused = write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", "0000")],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(matches!(refused, Error::Conflict(_)), "{refused}");
    assert!(refused.to_string().contains("is stale"), "{refused}");
    assert_eq!(files(&f), before);
}

#[test]
fn check_writes_nothing_and_a_write_that_changes_nothing_writes_nothing() {
    let f = fixture();
    let before = files(&f);
    let revision = rev(&f);
    let answer = write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &revision), ("check", "true")],
        &writer("chris"),
    )
    .unwrap();
    assert!(
        answer.starts_with(&format!("changed {CHRIS_NOTES}\n")),
        "{answer}"
    );
    assert!(answer.contains("check passed; nothing written"), "{answer}");
    assert_eq!(files(&f), before);
    assert_eq!(rev(&f), revision);

    // The mount as it is: nothing changes, and no file is touched, grants.json included.
    let grants_path = f.config.path().join("grants.json");
    let modified = std::fs::metadata(&grants_path)
        .ok()
        .and_then(|m| m.modified().ok());
    let answer = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[
            (
                "content",
                "chris = [\"read\", \"feed\", \"say\"]\nbrian = [\"read\"]\n",
            ),
            ("if", &revision),
            ("as", "application/json"),
        ],
        &writer("chris"),
    )
    .unwrap();
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["resources"][0]["state"], "unchanged", "{answer}");
    assert_eq!(answer["written"], false, "{answer}");
    assert_eq!(answer["revision"], revision.as_str(), "{answer}");
    assert_eq!(answer["grants"], serde_json::json!([]), "{answer}");
    assert_eq!(files(&f), before);
    assert_eq!(
        std::fs::metadata(&grants_path)
            .ok()
            .and_then(|m| m.modified().ok()),
        modified
    );
}

#[test]
fn deleting_a_mount_that_is_not_there_is_not_found() {
    let f = fixture();
    let refused = write(
        &f,
        Verb::Delete,
        "urn:layers:collab:name:chris:mount:layer:talk-bobby",
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(matches!(refused, Error::NotFound(_)), "{refused}");
    // A collaboration that does not exist is not created here.
    let refused = write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:dora",
        &[("content", "label = \"Dora\"\n"), ("if", &rev(&f))],
        &writer("dora"),
    )
    .unwrap_err();
    assert!(matches!(refused, Error::NotFound(_)), "{refused}");
    assert!(
        refused.to_string().contains("not created here"),
        "{refused}"
    );
}

#[test]
fn deep_and_large_bodies_are_refused_and_the_host_goes_on() {
    let f = fixture();
    let before = files(&f);
    let deep_toml = format!("chris = {}{}\n", "[".repeat(100_000), "]".repeat(100_000));
    let deep_json = format!(
        "{{\"chris\": {}{}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let large = format!("chris = [\"read\"]\n# {}\n", "x".repeat(1024 * 1024));
    for body in [&deep_toml, &deep_json, &large] {
        for iri in [CHRIS_NOTES, "urn:layers:collab:name:chris"] {
            let refused = write(
                &f,
                Verb::Sink,
                iri,
                &[("content", body), ("if", &rev(&f))],
                &writer("chris"),
            )
            .unwrap_err();
            assert!(
                matches!(refused, Error::InvalidArgument { .. }),
                "{refused}"
            );
        }
    }
    assert_eq!(files(&f), before);
    // The host still answers.
    write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f)), ("check", "true")],
        &writer("chris"),
    )
    .unwrap();
}

#[test]
fn two_writers_with_the_same_if_one_succeeds() {
    let f = fixture();
    let revision = rev(&f);
    let results: Vec<Result<String, Error>> = std::thread::scope(|s| {
        let handles: Vec<_> = ["feed", "say"]
            .into_iter()
            .map(|verb| {
                let (f, revision) = (&f, &revision);
                s.spawn(move || {
                    write(
                        f,
                        Verb::Sink,
                        CHRIS_NOTES,
                        &[
                            (
                                "content",
                                &format!("chris = [\"read\"]\nbrian = [\"read\", \"{verb}\"]\n"),
                            ),
                            ("if", revision),
                        ],
                        &writer("chris"),
                    )
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let ok = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(ok, 1, "{results:?}");
    let refused = results.into_iter().find_map(Result::err).unwrap();
    assert!(matches!(refused, Error::Conflict(_)), "{refused}");
}

#[test]
fn the_whole_manifest_is_replaced_as_toml_or_json() {
    let f = fixture();
    let toml = "label = \"Chris\"\n\n[[mount]]\nlayer = \"talk\"\nchris = [\"read\", \"feed\", \"say\"]\n\n[[mount]]\nlayer = \"notes\"\nchris = [\"read\"]\n";
    let answer = write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:chris",
        &[("content", toml), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    assert!(
        answer.starts_with("changed urn:layers:collab:name:chris\n"),
        "{answer}"
    );
    assert!(
        answer.contains("grant brian added=none removed="),
        "{answer}"
    );
    assert_eq!(file(&f, "collabs/chris.toml"), toml);
    let json = r#"{"label": "Chris", "mount": [{"layer": "talk", "chris": ["read"]}, {"layer": "notes", "chris": ["read"], "brian": ["read"]}]}"#;
    write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:chris",
        &[("content", json), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    let config = Config::load(f.config.path()).unwrap();
    assert_eq!(config.collabs["chris"].mounts.len(), 2);
    assert_eq!(config.collabs["chris"].label.as_deref(), Some("Chris"));
}

// Second round (ledger #4309, 2027-01-01).

/// Open the host again over `text` as chris's manifest.
fn with_chris(f: &mut Fixture, text: &str) {
    f.config.write("collabs/chris.toml", text);
    f.reopen();
}

fn mounts_of(f: &Fixture, collab: &str) -> Vec<String> {
    Config::load(f.config.path()).unwrap().collabs[collab]
        .mounts
        .iter()
        .map(|m| m.layer.clone())
        .collect()
}

#[test]
fn an_empty_mount_array_takes_mount_writes() {
    let mut f = fixture();
    // As a JSON manifest stores it.
    write(
        &f,
        Verb::Sink,
        "urn:layers:collab:name:chris",
        &[
            ("content", r#"{"label": "Chris", "mount": []}"#),
            ("if", &rev(&f)),
        ],
        &writer("chris"),
    )
    .unwrap();
    for text in [None, Some("label = \"Chris\"\nmount = []\n")] {
        if let Some(text) = text {
            with_chris(&mut f, text);
        }
        let answer = write(
            &f,
            Verb::Sink,
            CHRIS_NOTES,
            &[("content", "chris = [\"read\"]\n"), ("if", &rev(&f))],
            &writer("chris"),
        )
        .unwrap();
        assert!(answer.starts_with("changed "), "{answer}");
        assert_eq!(mounts_of(&f, "chris"), ["notes"]);
        let written = file(&f, "collabs/chris.toml");
        assert!(!written.contains("mount = ["), "{written}");
        write(
            &f,
            Verb::Delete,
            CHRIS_NOTES,
            &[("if", &rev(&f))],
            &writer("chris"),
        )
        .unwrap();
        assert!(mounts_of(&f, "chris").is_empty());
        // And a Delete of a mount the empty array does not hold is NotFound.
        let refused = write(
            &f,
            Verb::Delete,
            CHRIS_NOTES,
            &[("if", &rev(&f))],
            &writer("chris"),
        )
        .unwrap_err();
        assert!(matches!(refused, Error::NotFound(_)), "{refused}");
    }
}

#[test]
fn inline_mount_tables_take_mount_writes() {
    let mut f = fixture();
    let inline = "# Chris\nmount = [\n  { layer = \"talk\", chris = [\"read\", \"feed\", \"say\"], brian = [\"read\", \"feed\", \"say\"] },\n  { layer = \"notes\", chris = [\"read\", \"feed\", \"say\"], brian = [\"read\"] },\n]\n";
    with_chris(&mut f, inline);
    write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .expect("a Delete of an inline mount");
    assert_eq!(mounts_of(&f, "chris"), ["talk"]);
    assert!(file(&f, "collabs/chris.toml").starts_with("# Chris\n"));

    with_chris(&mut f, inline);
    write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", "chris = [\"read\"]\n"), ("if", &rev(&f))],
        &writer("chris"),
    )
    .expect("a Sink over an inline mount");
    assert_eq!(mounts_of(&f, "chris"), ["talk", "notes"]);
    let config = Config::load(f.config.path()).unwrap();
    assert_eq!(config.collabs["chris"].mounts[1].grants.len(), 1);
}

#[test]
fn a_key_that_reads_like_a_stale_revision_is_the_callers_body() {
    let f = fixture();
    let refused = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", "\"is stale\" = [\"read\"]\n"), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(
        matches!(refused, Error::InvalidArgument { .. }),
        "{refused}"
    );
}

#[cfg(unix)]
#[test]
fn the_hosts_own_failures_are_the_hosts() {
    let mut f = fixture();
    // A linked manifest: the host reads it, and refuses to rename over the link.
    let text = file(&f, "collabs/chris.toml");
    f.config.write("elsewhere/chris.toml", &text);
    let path = f.config.path().join("collabs/chris.toml");
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(f.config.path().join("elsewhere/chris.toml"), &path).unwrap();
    f.reopen();
    let refused = write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(matches!(refused, Error::Endpoint(_)), "{refused}");
    std::fs::remove_file(&path).unwrap();
    f.config.write("collabs/chris.toml", &text);
    f.reopen();

    // A read-only collabs/ (as any user but root sees it).
    use std::os::unix::fs::PermissionsExt;
    let collabs = f.config.path().join("collabs");
    std::fs::set_permissions(&collabs, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = collabs.join(".probe");
    let writable = std::fs::write(&probe, "").is_ok();
    let _ = std::fs::remove_file(&probe);
    let refused = write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    );
    std::fs::set_permissions(&collabs, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !writable {
        let refused = refused.unwrap_err();
        assert!(matches!(refused, Error::Endpoint(_)), "{refused}");
    }
}

#[test]
fn line_ends_a_byte_order_mark_and_a_heading_comment_survive() {
    let mut f = fixture();
    let crlf = format!("\u{feff}{}", CHRIS_TOML.replace('\n', "\r\n"));
    with_chris(&mut f, &crlf);
    write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", "chris = [\"read\"]\n"), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    let written = file(&f, "collabs/chris.toml");
    assert!(written.starts_with('\u{feff}'), "{written:?}");
    assert_eq!(
        written.matches('\n').count(),
        written.matches("\r\n").count(),
        "{written:?}"
    );
    assert!(
        written.contains("layer = \"notes\"\r\nchris = [\"read\"]\r\n"),
        "{written:?}"
    );
    // A Delete too.
    write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    let written = file(&f, "collabs/chris.toml");
    assert!(written.starts_with('\u{feff}'), "{written:?}");
    assert_eq!(
        written.matches('\n').count(),
        written.matches("\r\n").count(),
        "{written:?}"
    );

    // Deleting the first mount keeps the comment that heads the file.
    let headed = format!("# Chris's collaboration\n# kept\n\n# the talk room\n{CHRIS_TOML}");
    with_chris(&mut f, &headed);
    write(
        &f,
        Verb::Delete,
        "urn:layers:collab:name:chris:mount:layer:talk",
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    let written = file(&f, "collabs/chris.toml");
    assert!(
        written.starts_with("# Chris's collaboration\n# kept\n\n[[mount]]\nlayer = \"notes\"\n"),
        "{written}"
    );
    assert!(!written.contains("talk"), "{written}");
}

#[test]
fn the_comment_that_heads_the_file_stays() {
    let mut f = fixture();
    let sink = |f: &Fixture| {
        write(
            f,
            Verb::Sink,
            CHRIS_NOTES,
            &[("content", "chris = [\"read\"]\n"), ("if", &rev(f))],
            &writer("chris"),
        )
        .unwrap();
        file(f, "collabs/chris.toml")
    };
    let mount = "[[mount]]\nlayer = \"notes\"\nchris = [\"read\"]\n";

    // Above an empty array, with a key after it, and as the only key.
    with_chris(&mut f, "# heading\nmount = []\nlabel = \"C\"\n");
    assert_eq!(sink(&f), format!("# heading\nlabel = \"C\"\n\n{mount}"));
    with_chris(&mut f, "# heading\nmount = []\n");
    assert_eq!(sink(&f), format!("# heading\n\n{mount}"));

    // The only mount deleted, over a blank line that holds spaces, and one added again.
    with_chris(&mut f, &format!("# heading\n  \t\n{mount}"));
    write(
        &f,
        Verb::Delete,
        CHRIS_NOTES,
        &[("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap();
    assert_eq!(file(&f, "collabs/chris.toml"), "# heading\n  \t\n");
    assert_eq!(sink(&f), format!("# heading\n  \t\n{mount}"));
}

#[test]
fn a_refusal_of_many_lines_is_cut_too() {
    let f = fixture();
    let lines = "\n".repeat(60_000);
    let key = serde_json::json!({ lines.as_str(): 1 }).to_string();
    let long = "\u{202e}x".repeat(50_000);
    let revision = rev(&f);
    for (verb, args) in [
        (
            Verb::Sink,
            vec![("content", key.as_str()), ("if", &revision)],
        ),
        (
            Verb::Delete,
            vec![("content", long.as_str()), ("if", &revision)],
        ),
        (
            Verb::Delete,
            vec![("check", long.as_str()), ("if", &revision)],
        ),
    ] {
        let refused = write(&f, verb, CHRIS_NOTES, &args, &writer("chris"))
            .unwrap_err()
            .to_string();
        assert!(refused.len() < 20_000, "{} bytes", refused.len());
        assert!(!refused.contains('\u{202e}'), "{refused}");
    }
}

#[test]
fn a_comment_does_not_hide_nesting() {
    let f = fixture();
    let deep = format!(
        "# it's\nchris = {}\"read\"{}\n",
        "[".repeat(20),
        "]".repeat(20)
    );
    let refused = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", &deep), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err();
    assert!(
        refused.to_string().contains("MAX_WRITE_NESTING"),
        "{refused}"
    );
}

#[test]
fn a_mount_value_that_is_no_list_of_verbs_is_named() {
    let f = fixture();
    for body in [
        "chris = [\"read\"]\n[brian]\nx = 1\n",
        r#"{"chris": ["read"], "brian": {"x": 1}}"#,
        "chris = [\"read\"]\nbrian = [1]\n",
    ] {
        let refused = write(
            &f,
            Verb::Sink,
            CHRIS_NOTES,
            &[("content", body), ("if", &rev(&f))],
            &writer("chris"),
        )
        .unwrap_err();
        let said = refused.to_string();
        assert!(matches!(refused, Error::InvalidArgument { .. }), "{said}");
        assert!(
            said.contains("`brian`") && said.contains("list of verbs"),
            "{body}: {said}"
        );
        assert!(!said.contains("layer `"), "{said}");
    }
}

#[test]
fn json_that_names_a_key_twice_is_refused() {
    let f = fixture();
    let before = files(&f);
    for (iri, body) in [
        (
            CHRIS_NOTES,
            r#"{"chris": ["read"], "chris": ["read", "say"]}"#,
        ),
        (
            "urn:layers:collab:name:chris",
            r#"{"mount": [{"layer": "notes", "layer": "talk", "chris": ["read"]}]}"#,
        ),
    ] {
        let refused = write(
            &f,
            Verb::Sink,
            iri,
            &[("content", body), ("if", &rev(&f))],
            &writer("chris"),
        )
        .unwrap_err();
        assert!(
            matches!(refused, Error::InvalidArgument { .. }),
            "{refused}"
        );
        assert!(refused.to_string().contains("twice"), "{refused}");
    }
    assert_eq!(files(&f), before);
}

#[test]
fn a_refusal_is_cut_and_escapes_what_it_repeats() {
    let f = fixture();
    let long = format!("chris = [\"read\"\u{202e}\u{7}{}\n", "x".repeat(200_000));
    let refused = write(
        &f,
        Verb::Sink,
        CHRIS_NOTES,
        &[("content", &long), ("if", &rev(&f))],
        &writer("chris"),
    )
    .unwrap_err()
    .to_string();
    assert!(refused.len() < 4_000, "{} bytes", refused.len());
    assert!(
        !refused.contains('\u{202e}') && !refused.contains('\u{7}'),
        "{refused}"
    );
    assert!(refused.contains("\\u{202e}"), "{refused}");
}
