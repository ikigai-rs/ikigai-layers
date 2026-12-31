//! Layer state sealed at rest (ledger #2011): every state file is age ciphertext sealed to the
//! host's key; a plaintext directory is refused until one open migrates it; a wrong key opens
//! nothing; files are `0600` and directories `0700`.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::*;
use ikigai_core::Capability;
use ikigai_layers::at_rest::{KEY_CHECK, MAGIC};
use ikigai_layers::{Host, Migration, StateKey};

/// What a sealed feed line begins with: the base64 of the age header's first line.
const LINE_MAGIC: &str = "YWdlLWVuY3J5cHRpb24ub3JnL3Yx";

/// A message body and an offer title that must never appear on disk in the clear.
const BODY: &str = "canary-body-2011";
const TITLE: &str = "Task canary";

fn offer_named(name: &str) -> String {
    offer(name).replace(&format!("Task {name}"), TITLE)
}

/// Every regular file under `dir`, recursively.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                out.push(entry.path());
            }
        }
    }
    out.sort();
    out
}

/// The host's own lock file holds its pid, and its epoch file the feeds' epoch, which every
/// feed's JSON face gives its readers (ledger #4114): neither is layer state, and neither is
/// sealed.
fn is_lock(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == "host.lock" || n == ikigai_layers::feed::EPOCH_FILE)
}

/// No state file holds plaintext: each non-empty one is age (a feed, line by line), none
/// parses as Turtle, and none contains a word the layers were sent.
fn assert_sealed(state: &Path) {
    let mut checked = 0;
    for file in files(state) {
        if is_lock(&file) {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        if bytes.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for word in [BODY, TITLE, "ikigai-rs/ikigai-layers", "prov#"] {
            assert!(!text.contains(word), "{} holds `{word}`", file.display());
        }
        if file.file_name().is_some_and(|n| n == "feed.log") {
            for line in text.lines() {
                assert!(line.starts_with(LINE_MAGIC), "{}: {line}", file.display());
                assert!(!line.contains('\t'), "{}: {line}", file.display());
            }
        } else {
            assert!(bytes.starts_with(MAGIC), "{} is not age", file.display());
        }
        assert!(
            ikigai_layers::rdf::parse_turtle(&text).is_err(),
            "{} parses as Turtle",
            file.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "nothing was checked");
}

/// Swap the fixture's host for an empty one over a scratch directory, so the state directory
/// is free (its lock goes with the host), and answer the scratch, which must outlive it.
fn park(f: &mut Fixture) -> Scratch {
    let between = Scratch::new("parked");
    let empty = Host::open(
        between.path(),
        between.path().join("state"),
        &key(between.path()),
    )
    .expect("empty");
    f.kernel = kernel_over(&empty);
    f.host = empty;
    between
}

fn open_with(f: &Fixture, key: &StateKey, migration: Migration) -> Result<Arc<Host>, String> {
    Host::open_with(f.config.path(), f.state.path(), key, migration).map_err(|e| e.0)
}

/// The refusal of an open that must fail.
fn refusal(opened: Result<Arc<Host>, String>) -> String {
    match opened {
        Ok(_) => panic!("the open succeeded"),
        Err(e) => e,
    }
}

fn install(f: &mut Fixture, host: Arc<Host>) {
    f.kernel = kernel_over(&host);
    f.host = host;
}

/// The identity the fixture's key file holds.
fn identity(config: &Path) -> age::pq::Identity {
    current_identity(config)
}

/// Turn a sealed state directory into what a host before 0.3.0 left: every file opened in
/// place, each feed line opened, each pending tuple renamed to the id of its plaintext, and no
/// key check.
fn unseal_all(state: &Path, identity: &dyn age::Identity) {
    use base64::Engine;
    std::fs::remove_file(state.join(KEY_CHECK)).unwrap();
    for file in files(state) {
        let bytes = std::fs::read(&file).unwrap();
        if is_lock(&file) || bytes.is_empty() {
            continue;
        }
        if file.file_name().is_some_and(|n| n == "feed.log") {
            let text: String = String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(|line| {
                    let sealed = base64::engine::general_purpose::STANDARD
                        .decode(line)
                        .unwrap();
                    let opened = decrypt_with(identity, &sealed);
                    String::from_utf8(opened).unwrap() + "\n"
                })
                .collect();
            std::fs::write(&file, text).unwrap();
            continue;
        }
        let opened = decrypt_with(identity, &bytes);
        if file.extension().is_some_and(|x| x == "tuple") {
            std::fs::remove_file(&file).unwrap();
            let id = ikigai_intray::tuple_id(&opened);
            std::fs::write(file.with_file_name(format!("{id}.tuple")), opened).unwrap();
        } else {
            std::fs::write(&file, opened).unwrap();
        }
    }
}

/// `bytes` opened by age itself with `identity`.
fn decrypt_with(identity: &dyn age::Identity, bytes: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let decryptor = age::Decryptor::new_buffered(bytes).unwrap();
    let mut reader = decryptor.decrypt(std::iter::once(identity)).unwrap();
    let mut out = Vec::new();
    reader.read_to_end(&mut out).unwrap();
    out
}

fn feed_of(f: &Fixture, layer: &str) -> String {
    source(
        &f.kernel,
        &format!("urn:layer:{layer}:feed"),
        &[("after", "0")],
        &Capability::root(),
    )
}

/// Everything a reader sees of the fixture's layers, to compare before and after.
fn view(f: &Fixture) -> Vec<String> {
    let root = Capability::root();
    vec![
        feed_of(f, "talk"),
        feed_of(f, TASKS),
        source(&f.kernel, "urn:layer:talk:entries", &[], &root),
        source(&f.kernel, TUPLES, &[("as", "text/turtle")], &root),
        source(
            &f.kernel,
            TUPLES,
            &[("state", "taken"), ("as", "text/turtle")],
            &root,
        ),
    ]
}

/// Some of everything: two entries, two offers, one of them taken.
fn activity(f: &Fixture) -> String {
    say(&f.kernel, "talk", &participant("bobby"), &message(BODY)).unwrap();
    say(&f.kernel, "talk", &participant("brian"), &message("second")).unwrap();
    out(&f.kernel, &gonk(), &offer_named("a")).unwrap();
    out(&f.kernel, &gonk(), &offer_named("b")).unwrap();
    take(&f.kernel, &bobby_gonk(), &offer_iri("a")).unwrap()
}

/// A fixture whose task layer evaluates `match=` templates.
fn matching_fixture() -> Fixture {
    let mut f = fixture();
    f.config.write(
        "layers/tasks-bobby.toml",
        "model = \"tuplespace\"\nlabel = \"Tasks for Bobby\"\nshapes = \"tasks.shapes.ttl\"\ncontext = \"tasks.context.jsonld\"\naddressed = true\nmatch = true\n",
    );
    f.reopen();
    f
}

#[test]
fn a_channel_entry_is_sealed_on_disk_and_reads_back() {
    let f = fixture();
    let entry = say(&f.kernel, "talk", &participant("bobby"), &message(BODY)).unwrap();
    let id = entry.rsplit(':').next().unwrap();
    let file = f
        .state
        .path()
        .join("talk/graphs/bobby")
        .join(format!("{id}.ttl"));
    let bytes = std::fs::read(&file).unwrap();
    assert!(bytes.starts_with(MAGIC));
    assert!(!String::from_utf8_lossy(&bytes).contains(BODY));
    let read = source(
        &f.kernel,
        "urn:layer:talk:entries",
        &[],
        &member(&participant("bobby")),
    );
    assert!(read.contains(BODY), "{read}");
    assert_sealed(f.state.path());
}

#[test]
fn a_tuple_and_its_receipt_are_sealed_on_disk_and_read_back() {
    let f = matching_fixture();
    out(&f.kernel, &gonk(), &offer_named("a")).unwrap();
    out(&f.kernel, &gonk(), &offer("b")).unwrap();
    let inbox = f.state.path().join(TASKS).join("tuples/inbox");
    assert_eq!(files(&inbox).len(), 2);
    assert_sealed(f.state.path());
    let reader = tasker(&participant("bobby"));
    let one = source(&f.kernel, TUPLES, &[("tuple", &offer_iri("a"))], &reader);
    assert!(one.contains(TITLE), "{one}");
    // A template is matched against the opened tuples.
    let ask = format!("ASK {{ ?o <http://purl.org/dc/terms/title> \"{TITLE}\" }}");
    let hits = source(&f.kernel, TUPLES, &[("match", &ask)], &reader);
    assert_eq!(hits.lines().count(), 1, "{hits}");
    assert!(hits.contains(&offer_iri("a")), "{hits}");
    let taken = take(&f.kernel, &bobby_gonk(), &offer_iri("a")).unwrap();
    assert!(taken.contains(TITLE), "{taken}");
    let receipt = source(
        &f.kernel,
        TUPLES,
        &[("state", "taken"), ("tuple", &offer_iri("a"))],
        &reader,
    );
    assert!(
        receipt.contains(TITLE) && receipt.contains(&bobby_gonk()),
        "{receipt}"
    );
    assert_sealed(f.state.path());
}

#[test]
fn a_restart_keeps_the_feed_and_the_sequence() {
    let mut f = fixture();
    activity(&f);
    let before = view(&f);
    assert_eq!(feed_of(&f, "talk").lines().count(), 2);
    assert_eq!(feed_of(&f, TASKS).lines().count(), 3);
    f.reopen();
    assert_eq!(view(&f), before);
    let third = say(&f.kernel, "talk", &participant("bobby"), &message("third")).unwrap();
    assert_eq!(
        ikigai_layers::id::seq_of(third.rsplit(':').next().unwrap()),
        Some(3)
    );
    assert_sealed(f.state.path());
}

#[test]
fn a_plaintext_directory_is_refused_then_migrated_in_place() {
    let mut f = matching_fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    unseal_all(f.state.path(), &identity(f.config.path()));
    // What a host before this one left: plaintext Turtle and feed lines.
    let entries: Vec<PathBuf> = files(&f.state.path().join("talk/graphs"));
    let plain = std::fs::read_to_string(&entries[0]).unwrap();
    assert!(ikigai_layers::rdf::parse_turtle(&plain).is_ok(), "{plain}");
    let state = f.state.path().to_path_buf();
    assert!(
        std::panic::catch_unwind(|| assert_sealed(&state)).is_err(),
        "the scan finds plaintext when there is some"
    );
    let key = key(f.config.path());

    let refused = refusal(open_with(&f, &key, Migration::None));
    assert!(
        refused.contains("plaintext") && refused.contains("Migration::Reseal"),
        "{refused}"
    );
    let host = open_with(&f, &key, Migration::Reseal).expect("the migration");
    install(&mut f, host);
    drop(parked);
    assert_sealed(f.state.path());
    assert!(f.state.path().join(KEY_CHECK).exists());
    assert_eq!(view(&f), before);
    // And it works as before: a template, a take, a new entry, and a plain reopen.
    let ask = format!("ASK {{ ?o <http://purl.org/dc/terms/title> \"{TITLE}\" }}");
    let hits = source(
        &f.kernel,
        TUPLES,
        &[("match", &ask)],
        &tasker(&participant("bobby")),
    );
    assert!(hits.contains(&offer_iri("b")), "{hits}");
    take(&f.kernel, &bobby_gonk(), &offer_iri("b")).unwrap();
    say(&f.kernel, "talk", &participant("bobby"), &message("after")).unwrap();
    f.reopen();
    assert_eq!(feed_of(&f, TASKS).lines().count(), 4);
    assert_eq!(feed_of(&f, "talk").lines().count(), 3);
    assert_sealed(f.state.path());
}

#[test]
fn an_interrupted_migration_is_resumed() {
    use base64::Engine;
    let mut f = fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let me = identity(f.config.path());
    unseal_all(f.state.path(), &me);
    // A run that stopped part-way: one entry already sealed, the pending tuple stored again
    // sealed but its plaintext copy not yet taken, the feed's first line sealed and the rest
    // not, and a replacement left half-written.
    let state = f.state.path();
    let entry = files(&state.join("talk/graphs"))[0].clone();
    let plain = std::fs::read(&entry).unwrap();
    std::fs::write(&entry, sealed(f.config.path(), &plain)).unwrap();
    let inbox = state.join(TASKS).join("tuples/inbox");
    let tuple = std::fs::read(&files(&inbox)[0]).unwrap();
    let copy = sealed(f.config.path(), &tuple);
    let id = ikigai_intray::tuple_id(&copy);
    std::fs::write(inbox.join(format!("{id}.tuple")), copy).unwrap();
    let feed = state.join("talk/feed.log");
    let text = std::fs::read_to_string(&feed).unwrap();
    let mut lines = text.lines();
    let first = sealed_line(f.config.path(), lines.next().unwrap());
    let rest: String = lines.map(|l| format!("{l}\n")).collect();
    std::fs::write(&feed, format!("{first}\n{rest}")).unwrap();
    let half = sealed(f.config.path(), b"a replacement that never finished");
    std::fs::write(
        state.join(TASKS).join(".feed.log.partial"),
        &half[..half.len() / 2],
    )
    .unwrap();
    assert_eq!(
        files(&inbox).len(),
        2,
        "the tuple twice, plaintext and sealed"
    );
    let key = key(f.config.path());

    assert!(
        open_with(&f, &key, Migration::None).is_err(),
        "plaintext remains"
    );
    let host = open_with(&f, &key, Migration::Reseal).expect("the resumed migration");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_eq!(files(&inbox).len(), 1, "the tuple once, not twice");
    // Every feed line now opens with the current key alone.
    let reopened = std::fs::read_to_string(&feed).unwrap();
    for line in reopened.lines() {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(line)
            .unwrap();
        age::decrypt(&me, &bytes).unwrap();
    }
    assert_sealed(f.state.path());
    // A migration run again changes nothing.
    let parked = park(&mut f);
    let host = open_with(&f, &key, Migration::Reseal).expect("an idempotent migration");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
}

#[test]
fn a_wrong_key_is_refused_at_open() {
    let mut f = fixture();
    let parked = park(&mut f);
    // An EMPTY layer is refused too: the key check, not a record, is what says.
    let other = Scratch::new("other-key");
    let wrong = key(other.path());
    let refused = refusal(open_with(&f, &wrong, Migration::None));
    assert!(
        refused.contains("does not open this state directory") && refused.contains("state.key"),
        "{refused}"
    );
    assert!(open_with(&f, &wrong, Migration::Reseal).is_err());
    let host = open_with(&f, &key(f.config.path()), Migration::None).expect("the right key");
    install(&mut f, host);
    drop(parked);

    // With records and no key check, the first record refuses the wrong key.
    activity(&f);
    let parked = park(&mut f);
    std::fs::remove_file(f.state.path().join(KEY_CHECK)).unwrap();
    let refused = refusal(open_with(&f, &wrong, Migration::None));
    assert!(refused.contains("sealed to a key"), "{refused}");
    // And it wrote no key check of its own.
    assert!(!f.state.path().join(KEY_CHECK).exists());
    let host = open_with(&f, &key(f.config.path()), Migration::None).expect("the right key");
    install(&mut f, host);
    drop(parked);
    assert!(f.state.path().join(KEY_CHECK).exists());
}

#[test]
fn a_missing_or_malformed_identity_is_refused_naming_it() {
    let dir = Scratch::new("bad-keys");
    let missing = StateKey::load(dir.path().join("absent.key")).unwrap_err().0;
    assert!(
        missing.contains("absent.key") && missing.contains("does not exist"),
        "{missing}"
    );
    dir.write("empty.key", "# nothing here\n\n");
    #[cfg(unix)]
    set_mode(&dir.path().join("empty.key"), 0o600);
    let empty = StateKey::load(dir.path().join("empty.key")).unwrap_err().0;
    assert!(empty.contains("holds no age identity"), "{empty}");
    dir.write(
        "bad.key",
        "# a comment\nAGE-SECRET-KEY-1NOTAREALKEYATALLBUTSECRETLOOKING\n",
    );
    #[cfg(unix)]
    set_mode(&dir.path().join("bad.key"), 0o600);
    let bad = StateKey::load(dir.path().join("bad.key")).unwrap_err().0;
    assert!(bad.contains("line 2"), "{bad}");
    assert!(
        !bad.contains("NOTAREALKEY"),
        "the line is never echoed: {bad}"
    );
}

#[test]
fn a_new_key_is_rotated_in_and_the_old_one_dropped() {
    let mut f = fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = identity(f.config.path());
    let new = age::pq::Identity::generate();
    let both = f.config.path().join("rotating.key");
    write_identities(&both, &[&new, &old]);
    let rotating = StateKey::load(&both).unwrap();
    assert_eq!(rotating.recipient(), new.to_public().to_string());
    // Both keys open everything as it is; the migration seals it all to the new one.
    let host = open_with(&f, &rotating, Migration::None).expect("old files open");
    drop(host);
    let host = open_with(&f, &rotating, Migration::Reseal).expect("the rotation");
    drop(host);
    let only_new = f.config.path().join("new.key");
    write_identity(&only_new, &new);
    let host = open_with(&f, &StateKey::load(&only_new).unwrap(), Migration::None)
        .expect("the new key alone");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_sealed(f.state.path());
    // The old key alone no longer opens it.
    let parked = park(&mut f);
    let refused = refusal(open_with(&f, &key(f.config.path()), Migration::None));
    assert!(refused.contains("does not open"), "{refused}");
    drop(parked);
}

/// A scratch directory holding a valid identity file at `state.key`, `0600` in a `0700`
/// directory, and the file's path and secret line.
#[cfg(unix)]
fn private_key(label: &str) -> (Scratch, PathBuf, String) {
    use age::secrecy::ExposeSecret;
    let dir = Scratch::new(label);
    let identity = age::pq::Identity::generate();
    let path = dir.path().join("state.key");
    write_identity(&path, &identity);
    let secret = identity.to_string().expose_secret().to_string();
    (dir, path, secret)
}

#[cfg(unix)]
#[test]
fn a_key_another_account_can_read_or_write_is_refused_naming_the_chmod() {
    let (_dir, path, secret) = private_key("key-mode");
    for mode in [0o644, 0o640, 0o604, 0o660, 0o620, 0o602, 0o666] {
        set_mode(&path, mode);
        let refused = StateKey::load(&path).unwrap_err().0;
        assert!(
            refused.contains(&format!("mode {mode:04o}"))
                && refused.contains(&format!("`chmod 600 {}`", path.display())),
            "{refused}"
        );
        assert!(!refused.contains(&secret), "never echoed: {refused}");
    }
    for mode in [0o600, 0o400] {
        set_mode(&path, mode);
        StateKey::load(&path).expect("a key only its owner can reach");
    }
}

#[cfg(unix)]
#[test]
fn a_key_in_a_directory_another_account_can_write_is_refused_naming_the_chmod() {
    let (dir, path, _) = private_key("key-dir");
    for mode in [0o770, 0o775, 0o707, 0o777] {
        set_mode(dir.path(), mode);
        let refused = StateKey::load(&path).unwrap_err().0;
        assert!(
            refused.contains(&format!("mode {mode:04o}"))
                && refused.contains(&format!("`chmod go-w {}`", dir.path().display())),
            "{refused}"
        );
    }
    // Reading a directory lists names only, and the sticky bit keeps others from replacing
    // what they do not own (`/dev/shm`, say).
    for mode in [0o700, 0o750, 0o755, 0o1777] {
        set_mode(dir.path(), mode);
        StateKey::load(&path).expect("a directory only its owner can change");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_key_is_checked_where_it_lands() {
    let (target, path, _) = private_key("key-target");
    let links = Scratch::new("key-link");
    let link = links.path().join("state.key");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    StateKey::load(&link).expect("a link to a private key");

    set_mode(&path, 0o644);
    let refused = StateKey::load(&link).unwrap_err().0;
    assert!(refused.contains("mode 0644"), "{refused}");
    set_mode(&path, 0o600);

    // The target is named where the link resolves, so canonically: on macOS the temp dir
    // `/var/folders/...` is a link to `/private/var/folders/...` (ledger #4090). The link's
    // own directory is named as the path to the key gives it.
    set_mode(target.path(), 0o777);
    let refused = StateKey::load(&link).unwrap_err().0;
    let landed = std::fs::canonicalize(target.path()).unwrap();
    assert!(
        refused.contains(&format!("`chmod go-w {}`", landed.display())),
        "{refused}"
    );
    set_mode(target.path(), 0o700);

    set_mode(links.path(), 0o777);
    let refused = StateKey::load(&link).unwrap_err().0;
    assert!(
        refused.contains(&format!("`chmod go-w {}`", links.path().display())),
        "{refused}"
    );
}

#[cfg(unix)]
#[test]
fn a_path_with_a_space_is_quoted_in_the_chmod() {
    let dir = Scratch::new("key-quoted");
    let path = dir.path().join("my state.key");
    write_identity(&path, &age::pq::Identity::generate());
    set_mode(&path, 0o644);
    let refused = StateKey::load(&path).unwrap_err().0;
    assert!(
        refused.contains(&format!("`chmod 600 '{}'`", path.display())),
        "{refused}"
    );
}

#[cfg(unix)]
#[test]
fn files_are_0600_and_directories_0700() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777;
    let check = |state: &Path| {
        let mut stack = vec![state.to_path_buf()];
        while let Some(dir) = stack.pop() {
            assert_eq!(mode(&dir), 0o700, "{}", dir.display());
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    assert_eq!(mode(&path), 0o600, "{}", path.display());
                }
            }
        }
    };
    let mut f = fixture();
    // As written, with nothing tightened after the fact: intray's own files included.
    activity(&f);
    check(f.state.path());
    // State from before modes were set is tightened by the next open.
    let loose = f.state.path().join("talk/graphs/bobby");
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
    let feed = f.state.path().join("talk/feed.log");
    std::fs::set_permissions(&feed, std::fs::Permissions::from_mode(0o644)).unwrap();
    f.reopen();
    check(f.state.path());
}

/// The names of the files directly in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

/// Ledger #2017: a rotation re-encodes each pending tuple through intray (a new id, since an id
/// is the hash of the stored bytes) and the index follows it, keeping its seq; a tuple in a
/// settled stage moves to its new id with its note, rather than being sealed in place under a
/// name it no longer hashes to.
#[test]
fn a_reseal_moves_tuples_to_new_ids_and_keeps_their_seqs() {
    let mut f = matching_fixture();
    out(&f.kernel, &gonk(), &offer_named("a")).unwrap();
    out(&f.kernel, &gonk(), &offer("b")).unwrap();
    let space = f.state.path().join(TASKS).join("tuples");
    let inbox = space.join("inbox");
    let old_ids = names(&inbox);
    assert_eq!(old_ids.len(), 2);
    let reader = tasker(&participant("bobby"));
    let listed = source(&f.kernel, TUPLES, &[], &reader);
    // A dead letter and a settled answer, as a reactor over this space would leave them.
    let dead = sealed(f.config.path(), b"a dead letter");
    let dead_id = ikigai_intray::tuple_id(&dead);
    std::fs::write(space.join("error").join(format!("{dead_id}.tuple")), &dead).unwrap();
    std::fs::write(
        space.join("error").join(format!("{dead_id}.err")),
        "a note\n",
    )
    .unwrap();
    let done = sealed(f.config.path(), b"a settled tuple");
    let done_id = ikigai_intray::tuple_id(&done);
    std::fs::write(space.join("outbox").join(format!("{done_id}.tuple")), &done).unwrap();
    std::fs::write(
        space.join("outbox").join(format!("{done_id}.out")),
        sealed(f.config.path(), b"what the handler said"),
    )
    .unwrap();

    let parked = park(&mut f);
    let old = identity(f.config.path());
    let new = age::pq::Identity::generate();
    let both = f.config.path().join("rotating.key");
    write_identities(&both, &[&new, &old]);
    let rotating = StateKey::load(&both).unwrap();
    let host = open_with(&f, &rotating, Migration::Reseal).expect("the rotation");
    install(&mut f, host);
    drop(parked);

    let new_ids = names(&inbox);
    assert_eq!(new_ids.len(), 2);
    assert!(new_ids.iter().all(|n| !old_ids.contains(n)), "{new_ids:?}");
    for name in &new_ids {
        let bytes = std::fs::read(inbox.join(name)).unwrap();
        assert_eq!(format!("{}.tuple", ikigai_intray::tuple_id(&bytes)), *name);
        age::decrypt(&new, &bytes).expect("sealed to the new key");
    }
    // The same tuples, the same seqs, in the same order.
    assert_eq!(source(&f.kernel, TUPLES, &[], &reader), listed);
    let ask = format!("ASK {{ ?o <http://purl.org/dc/terms/title> \"{TITLE}\" }}");
    let hits = source(&f.kernel, TUPLES, &[("match", &ask)], &reader);
    assert_eq!(hits.lines().count(), 1, "{hits}");
    assert!(hits.contains(&offer_iri("a")), "{hits}");
    take(&f.kernel, &bobby_gonk(), &offer_iri("a")).unwrap();

    for (stage, old_id, note, plain) in [
        ("error", &dead_id, "err", b"a dead letter".as_slice()),
        ("outbox", &done_id, "out", b"a settled tuple".as_slice()),
    ] {
        let dir = space.join(stage);
        let left = names(&dir);
        assert_eq!(left.len(), 2, "{stage}: {left:?}");
        assert!(
            left.iter().all(|n| !n.starts_with(old_id.as_str())),
            "{left:?}"
        );
        let tuple = left.iter().find(|n| n.ends_with(".tuple")).unwrap();
        let bytes = std::fs::read(dir.join(tuple)).unwrap();
        let id = ikigai_intray::tuple_id(&bytes);
        assert_eq!(format!("{id}.tuple"), *tuple);
        assert_eq!(age::decrypt(&new, &bytes).unwrap(), plain);
        assert!(left.contains(&format!("{id}.{note}")), "{left:?}");
    }
    let answer = std::fs::read(
        space.join("outbox").join(
            names(&space.join("outbox"))
                .iter()
                .find(|n| n.ends_with(".out"))
                .unwrap(),
        ),
    )
    .unwrap();
    assert_eq!(
        age::decrypt(&new, &answer).unwrap(),
        b"what the handler said"
    );
}

// Post-quantum (ledger #4713): write hybrid, read everything.

/// What age writes for a hybrid recipient, and for an X25519 one, in a file's header.
const HYBRID: &str = "-> mlkem768x25519 ";
const CLASSICAL: &str = "-> X25519 ";

/// The recipient stanza lines of an age file's header (not age's random `-grease` ones).
fn stanzas(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .skip(1)
        .take_while(|l| !l.starts_with("---"))
        .filter(|l| {
            l.starts_with("-> ") && !l.split(' ').nth(1).is_some_and(|t| t.ends_with("-grease"))
        })
        .map(str::to_string)
        .collect()
}

/// Every sealed file (and feed line) of the layers and the key check, as age headers, skipping
/// the copies an upgrade keeps.
fn headers(state: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    use base64::Engine;
    let mut out = Vec::new();
    for file in files(state) {
        if is_lock(&file) || in_backup(state, &file) || file.extension().is_some_and(|x| x == "err")
        {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        if bytes.is_empty() {
            continue;
        }
        if file.file_name().is_some_and(|n| n == "feed.log") {
            for line in String::from_utf8(bytes).unwrap().lines() {
                let sealed = base64::engine::general_purpose::STANDARD
                    .decode(line)
                    .unwrap();
                out.push((file.clone(), sealed));
            }
        } else {
            out.push((file, bytes));
        }
    }
    assert!(!out.is_empty());
    out
}

fn in_backup(state: &Path, file: &Path) -> bool {
    file.strip_prefix(state)
        .unwrap()
        .components()
        .next()
        .is_some_and(|c| {
            c.as_os_str()
                .to_string_lossy()
                .starts_with(ikigai_layers::at_rest::BACKUP_PREFIX)
        })
}

/// Every state file is sealed to hybrid recipients only, and age opens it with `identity`.
fn assert_hybrid(state: &Path, identity: &age::pq::Identity) {
    for (file, bytes) in headers(state) {
        let kinds = stanzas(&bytes);
        assert!(
            !kinds.is_empty() && kinds.iter().all(|s| s.starts_with(HYBRID)),
            "{}: {kinds:?}",
            file.display()
        );
        decrypt_with(identity, &bytes);
    }
}

/// The copies of the state directory an upgrade kept.
fn backups(state: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(state)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(ikigai_layers::at_rest::BACKUP_PREFIX)
        })
        .collect();
    out.sort();
    out
}

/// A new X25519 identity, the older shape: age 0.13 deprecates minting one, and every release
/// before this one used one.
#[allow(deprecated)]
fn x25519_identity() -> age::x25519::Identity {
    age::x25519::Identity::generate()
}

/// Turn the fixture's state into what every release from 0.3.0 to 0.13.0 left, built with age
/// directly: an X25519 identity file (`age-keygen -o`), and every file, feed line and the key
/// check sealed to its X25519 recipient. Answers the identity.
fn older_shape(f: &Fixture) -> age::x25519::Identity {
    use base64::Engine;
    let state = f.state.path();
    unseal_all(state, &identity(f.config.path()));
    let old = x25519_identity();
    let seal = |bytes: &[u8]| age::encrypt(&old.to_public(), bytes).unwrap();
    for file in files(state) {
        let bytes = std::fs::read(&file).unwrap();
        if is_lock(&file) || bytes.is_empty() || file.extension().is_some_and(|x| x == "err") {
            continue;
        }
        if file.file_name().is_some_and(|n| n == "feed.log") {
            let text: String = String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(|l| {
                    base64::engine::general_purpose::STANDARD.encode(seal(l.as_bytes())) + "\n"
                })
                .collect();
            std::fs::write(&file, text).unwrap();
        } else if file.extension().is_some_and(|x| x == "tuple") {
            let sealed = seal(&bytes);
            std::fs::remove_file(&file).unwrap();
            let id = ikigai_intray::tuple_id(&sealed);
            std::fs::write(file.with_file_name(format!("{id}.tuple")), sealed).unwrap();
        } else {
            std::fs::write(&file, seal(&bytes)).unwrap();
        }
    }
    std::fs::write(
        state.join(KEY_CHECK),
        seal(b"ikigai-layers: this state directory is sealed to this key\n"),
    )
    .unwrap();
    write_identity(&f.config.path().join("state.key"), &old);
    for (file, bytes) in headers(state) {
        assert!(
            stanzas(&bytes).iter().all(|s| s.starts_with(CLASSICAL)),
            "{}",
            file.display()
        );
    }
    old
}

#[test]
fn every_file_the_host_writes_is_sealed_to_a_hybrid_recipient() {
    let f = matching_fixture();
    activity(&f);
    let key = key(f.config.path());
    assert!(key.is_post_quantum() && key.recipient().starts_with("age1pq1"));
    assert_sealed(f.state.path());
    assert_hybrid(f.state.path(), &identity(f.config.path()));
}

#[test]
fn an_older_release_state_is_refused_then_upgraded_to_hybrid() {
    let mut f = matching_fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let old_key_text = std::fs::read(&key_path).unwrap();
    let classical = StateKey::load(&key_path).expect("an older release's key loads");
    assert!(!classical.is_post_quantum());

    // A plain open refuses, saying what to do, and writes nothing.
    let refused = refusal(open_with(&f, &classical, Migration::None));
    assert!(
        refused.contains("begins with an X25519 identity")
            && refused.contains("`Migration::Reseal`")
            && refused.contains("age-keygen -pq")
            && refused.contains("state.key"),
        "{refused}"
    );
    assert_eq!(std::fs::read(&key_path).unwrap(), old_key_text);
    assert!(backups(f.state.path()).is_empty());

    let host = open_with(&f, &classical, Migration::Reseal).expect("the upgrade");
    install(&mut f, host);
    drop(parked);
    // The key file: a hybrid identity first, the X25519 one after it, and the copy beside it.
    let upgraded = StateKey::load(&key_path).unwrap();
    assert!(upgraded.is_post_quantum());
    let text = std::fs::read_to_string(&key_path).unwrap();
    assert!(
        text.contains(&KeyLine::line(&old)),
        "the old identity is kept"
    );
    let copy = f.config.path().join("state.key.before-hybrid");
    assert_eq!(std::fs::read(&copy).unwrap(), old_key_text);
    // The state: every file hybrid, a reader sees what it saw, and one copy kept as it was.
    let hybrid = identity(f.config.path());
    assert_hybrid(f.state.path(), &hybrid);
    assert_sealed(f.state.path());
    assert_eq!(view(&f), before);
    let kept = backups(f.state.path());
    assert_eq!(kept.len(), 1, "{kept:?}");
    let kept_entry = files(&kept[0].join("talk/graphs"))[0].clone();
    let kept_bytes = std::fs::read(kept_entry).unwrap();
    assert!(stanzas(&kept_bytes)[0].starts_with(CLASSICAL));
    age::decrypt(&old, &kept_bytes).expect("the copy opens with the old key");

    // Idempotent: run again, nothing changes and nothing more is copied.
    let parked = park(&mut f);
    let key_now = std::fs::read(&key_path).unwrap();
    let host = open_with(&f, &upgraded, Migration::Reseal).expect("a second run");
    install(&mut f, host);
    drop(parked);
    assert_eq!(std::fs::read(&key_path).unwrap(), key_now);
    assert_eq!(backups(f.state.path()), kept);
    assert_eq!(view(&f), before);
    // And a plain open works, and writes hybrid.
    f.reopen();
    say(&f.kernel, "talk", &participant("bobby"), &message("after")).unwrap();
    assert_hybrid(f.state.path(), &hybrid);
}

#[test]
fn a_hybrid_key_reads_older_x25519_files_without_a_migration_and_writes_hybrid() {
    let mut f = fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    // The operator put a hybrid identity first by hand and kept the X25519 one after it.
    let hybrid = age::pq::Identity::generate();
    let key_path = f.config.path().join("state.key");
    write_identities(&key_path, &[&hybrid, &old]);
    let key = StateKey::load(&key_path).unwrap();
    let host = open_with(&f, &key, Migration::None).expect("X25519 files open");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    let entry = say(&f.kernel, "talk", &participant("bobby"), &message("new")).unwrap();
    let id = entry.rsplit(':').next().unwrap();
    let written = std::fs::read(
        f.state
            .path()
            .join("talk/graphs/bobby")
            .join(format!("{id}.ttl")),
    )
    .unwrap();
    let kinds = stanzas(&written);
    assert!(
        kinds.len() == 1 && kinds[0].starts_with(HYBRID),
        "{kinds:?}"
    );
    age::decrypt(&hybrid, &written).unwrap();
    assert!(age::decrypt(&old, &written).is_err(), "never X25519 too");
}

#[test]
fn an_upgrade_that_stopped_part_way_is_finished_by_running_it_again() {
    use base64::Engine;
    let mut f = matching_fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let old_key_text = std::fs::read(&key_path).unwrap();
    // A run that stopped after step one: the key file copied and upgraded (here by hand, as
    // the run would have), a half-made copy of the state directory, one entry and the first
    // feed line already hybrid, the rest X25519, and a replacement left half-written.
    std::fs::write(
        f.config.path().join("state.key.before-hybrid"),
        &old_key_text,
    )
    .unwrap();
    let hybrid = age::pq::Identity::generate();
    write_identities(&key_path, &[&hybrid, &old]);
    let state = f.state.path();
    let half = state.join(format!(
        "{}1.partial",
        ikigai_layers::at_rest::BACKUP_PREFIX
    ));
    std::fs::create_dir_all(half.join("talk")).unwrap();
    std::fs::write(half.join("talk/feed.log"), "half").unwrap();
    let entry = files(&state.join("talk/graphs"))[0].clone();
    let opened = age::decrypt(&old, &std::fs::read(&entry).unwrap()).unwrap();
    std::fs::write(&entry, age::encrypt(&hybrid.to_public(), &opened).unwrap()).unwrap();
    let feed = state.join("talk/feed.log");
    let text = std::fs::read_to_string(&feed).unwrap();
    let mut lines = text.lines();
    let b64 = &base64::engine::general_purpose::STANDARD;
    let first = age::decrypt(&old, &b64.decode(lines.next().unwrap()).unwrap()).unwrap();
    let first = b64.encode(age::encrypt(&hybrid.to_public(), &first).unwrap());
    let rest: String = lines.map(|l| format!("{l}\n")).collect();
    std::fs::write(&feed, format!("{first}\n{rest}")).unwrap();
    std::fs::write(
        state.join(TASKS).join(".feed.log.partial"),
        b"age-encryption.org/v1\n-> ",
    )
    .unwrap();

    let key = StateKey::load(&key_path).unwrap();
    let host = open_with(&f, &key, Migration::Reseal).expect("the resumed upgrade");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_hybrid(f.state.path(), &hybrid);
    assert!(!half.exists(), "the half-made copy is gone");
    assert_eq!(backups(f.state.path()).len(), 1);
    // The key step saw a hybrid key and left it, and the copy beside it, alone.
    assert_eq!(
        std::fs::read(f.config.path().join("state.key.before-hybrid")).unwrap(),
        old_key_text
    );
    assert_eq!(
        std::fs::read_to_string(&key_path)
            .unwrap()
            .matches("AGE-SECRET-KEY-PQ-1")
            .count(),
        1
    );
}

/// The downgrade for an older release, which reads neither a hybrid identity nor a hybrid
/// file: the key file's copy back in place, and the state directory's layers and key check
/// moved back from the NEWEST copy, whose folder is then removed (see
/// [`go_back_keeping_the_copy`] for the README's way, which keeps it). Then checks what an older
/// release needs: an X25519-only key file, and every file opening with `old`.
fn downgrade(f: &Fixture, old: &age::x25519::Identity) {
    let key_path = f.config.path().join("state.key");
    std::fs::copy(f.config.path().join("state.key.before-hybrid"), &key_path).unwrap();
    let state = f.state.path().to_path_buf();
    let copy = backups(&state)
        .pop()
        .expect("a copy of the state directory");
    for entry in std::fs::read_dir(&copy).unwrap() {
        let from = entry.unwrap().path();
        let to = state.join(from.file_name().unwrap());
        if to.is_dir() {
            std::fs::remove_dir_all(&to).unwrap();
        }
        std::fs::rename(&from, &to).unwrap();
    }
    std::fs::remove_dir(&copy).unwrap();
    let text = std::fs::read_to_string(&key_path).unwrap();
    assert!(!text.contains("AGE-SECRET-KEY-PQ-1"));
    for (file, bytes) in headers(&state) {
        age::decrypt(old, &bytes).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}

/// Copy a tree as it is, for a copy an earlier run made.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "host.lock" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &to.join(&name));
        } else {
            std::fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

#[test]
fn an_upgrade_that_stopped_after_its_copy_keeps_that_one_copy_to_go_back_to() {
    let mut f = matching_fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let old_key_text = std::fs::read(&key_path).unwrap();
    // A run that stopped AFTER its copy of the state directory was complete: step one done
    // (the key file copied and upgraded), the copy renamed into place, and then two entries
    // sealed again to the hybrid identity before the power went.
    let key_copy = f.config.path().join("state.key.before-hybrid");
    std::fs::write(&key_copy, &old_key_text).unwrap();
    #[cfg(unix)]
    set_mode(&key_copy, 0o600);
    let hybrid = age::pq::Identity::generate();
    write_identities(&key_path, &[&hybrid, &old]);
    let state = f.state.path().to_path_buf();
    let copy = state.join(format!("{}1", ikigai_layers::at_rest::BACKUP_PREFIX));
    copy_tree(&state, &copy);
    for entry in files(&state.join("talk/graphs")) {
        let opened = age::decrypt(&old, &std::fs::read(&entry).unwrap()).unwrap();
        std::fs::write(&entry, age::encrypt(&hybrid.to_public(), &opened).unwrap()).unwrap();
    }

    // Run again: it finishes the reseal and keeps the one copy, adding none.
    let key = StateKey::load(&key_path).unwrap();
    let host = open_with(&f, &key, Migration::Reseal).expect("the resumed upgrade");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_hybrid(&state, &hybrid);
    assert_eq!(backups(&state), vec![copy.clone()]);
    for file in files(&copy) {
        let bytes = std::fs::read(&file).unwrap();
        let kinds = stanzas(&bytes);
        assert!(
            kinds.iter().all(|k| k.starts_with(CLASSICAL)),
            "{}: {kinds:?}",
            file.display()
        );
    }

    // And going back from that copy gives an older release every file, as it left them.
    let parked = park(&mut f);
    downgrade(&f, &old);
    let classical = StateKey::load(&key_path).unwrap();
    let host = open_with(&f, &classical, Migration::Reseal).expect("the re-upgrade");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_hybrid(&state, &identity(f.config.path()));
    assert_eq!(backups(&state).len(), 1);
}

/// Set in the child of [`every_open_names_what_the_upgrade_kept_until_it_is_gone`].
const LEFTOVERS_CHILD: &str = "IKIGAI_LAYERS_LEFTOVERS_CHILD";

/// The child's half: upgrade an older release's state, open it plainly, take away what the
/// upgrade kept, and open it plainly again, marking each open on stderr.
#[test]
fn leftovers_child() {
    if std::env::var_os(LEFTOVERS_CHILD).is_none() {
        return;
    }
    let mut f = matching_fixture();
    activity(&f);
    let parked = park(&mut f);
    older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let classical = StateKey::load(&key_path).unwrap();
    drop(open_with(&f, &classical, Migration::Reseal).expect("the upgrade"));
    let upgraded = StateKey::load(&key_path).unwrap();
    eprintln!("MARK kept");
    drop(open_with(&f, &upgraded, Migration::None).expect("a plain open"));
    // The downgrade window closed: the copies deleted, the X25519 line dropped.
    for copy in backups(f.state.path()) {
        std::fs::remove_dir_all(copy).unwrap();
    }
    std::fs::remove_file(f.config.path().join("state.key.before-hybrid")).unwrap();
    write_identity(&key_path, &identity(f.config.path()));
    let hybrid_only = StateKey::load(&key_path).unwrap();
    eprintln!("MARK gone");
    drop(open_with(&f, &hybrid_only, Migration::None).expect("a plain open"));
    eprintln!("MARK end");
    drop(parked);
}

#[test]
fn every_open_names_what_the_upgrade_kept_until_it_is_gone() {
    let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            "leftovers_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(LEFTOVERS_CHILD, "1")
        .output()
        .expect("the child runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let section = |from: &str, to: &str| -> Vec<String> {
        let start = stderr
            .find(from)
            .unwrap_or_else(|| panic!("{from}: {stderr}"));
        let end = stderr.find(to).unwrap_or_else(|| panic!("{to}: {stderr}"));
        stderr[start..end]
            .lines()
            .filter(|l| l.starts_with("ikigai-layers: still kept"))
            .map(str::to_string)
            .collect()
    };
    let kept = section("MARK kept", "MARK gone");
    assert_eq!(kept.len(), 1, "one line per open: {stderr}");
    let line = &kept[0];
    assert!(
        line.contains(ikigai_layers::at_rest::BACKUP_PREFIX)
            && line.contains("state.key.before-hybrid")
            && line.contains("the X25519 identity line in")
            && line.contains("delete the copies")
            && line.contains("drop the X25519 identity"),
        "{line}"
    );
    assert!(section("MARK gone", "MARK end").is_empty(), "{stderr}");
}

#[test]
fn a_downgrade_restores_the_copies_and_a_second_upgrade_works() {
    let mut f = matching_fixture();
    activity(&f);
    let before = view(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let classical = StateKey::load(&key_path).unwrap();
    drop(open_with(&f, &classical, Migration::Reseal).expect("the upgrade"));

    downgrade(&f, &old);

    // The re-upgrade: the same steps again, from the restored state.
    let classical = StateKey::load(&key_path).unwrap();
    assert!(refusal(open_with(&f, &classical, Migration::None)).contains("X25519"));
    let host = open_with(&f, &classical, Migration::Reseal).expect("the second upgrade");
    install(&mut f, host);
    drop(parked);
    assert_eq!(view(&f), before);
    assert_hybrid(f.state.path(), &identity(f.config.path()));
    assert_eq!(backups(f.state.path()).len(), 1);
}

#[cfg(unix)]
#[test]
fn an_x25519_key_the_host_cannot_rewrite_is_refused_with_the_manual_step() {
    let mut f = fixture();
    let parked = park(&mut f);
    // A key in a directory this account cannot write (a credential store, say).
    let store = Scratch::new("read-only-key");
    let path = store.path().join("state.key");
    write_identity(&path, &x25519_identity());
    set_mode(store.path(), 0o500);
    let key = StateKey::load(&path).unwrap();
    // A state directory sealed to nothing yet: the key check is what an upgrade would write.
    std::fs::remove_file(f.state.path().join(KEY_CHECK)).unwrap();
    let refused = open_with(&f, &key, Migration::Reseal);
    set_mode(store.path(), 0o700);
    // Root writes anywhere; then the upgrade simply succeeds.
    if is_root() {
        drop(refused.expect("root rewrote it"));
    } else {
        let refused = refusal(refused);
        assert!(
            refused.contains("cannot be upgraded in place") && refused.contains("age-keygen -pq"),
            "{refused}"
        );
    }
    drop(parked);
}

#[cfg(unix)]
fn is_root() -> bool {
    // SAFETY: geteuid takes nothing and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Going back as the README says (ledger #5508): the key file's copy back in place, everything
/// in the state directory but the copies moved out, and the newest copy's contents copied in,
/// so the copy itself stays where it was.
fn go_back_keeping_the_copy(f: &Fixture, moved_out: &Path) {
    let key_path = f.config.path().join("state.key");
    std::fs::copy(f.config.path().join("state.key.before-hybrid"), &key_path).unwrap();
    let state = f.state.path().to_path_buf();
    let copy = backups(&state)
        .pop()
        .expect("a copy of the state directory");
    for entry in std::fs::read_dir(&state).unwrap() {
        let from = entry.unwrap().path();
        let name = from.file_name().unwrap().to_owned();
        if !name
            .to_string_lossy()
            .starts_with(ikigai_layers::at_rest::BACKUP_PREFIX)
        {
            std::fs::rename(&from, moved_out.join(name)).unwrap();
        }
    }
    copy_tree(&copy, &state);
}

/// What an older release does while the operator is back on it: write an entry sealed to its
/// X25519 identity `old`. Written here by this release with a throwaway hybrid identity first,
/// then every file and feed line sealed to that identity sealed again to `old`, and the key
/// file left as it was.
fn write_while_back(f: &mut Fixture, old: &age::x25519::Identity, body: &str) {
    use base64::Engine;
    let key_path = f.config.path().join("state.key");
    let kept = std::fs::read(&key_path).unwrap();
    let scratch = age::pq::Identity::generate();
    write_identities(&key_path, &[&scratch, old]);
    let key = StateKey::load(&key_path).unwrap();
    let host = open_with(f, &key, Migration::None).expect("the older release's open");
    say(
        &kernel_over(&host),
        "talk",
        &participant("bobby"),
        &message(body),
    )
    .unwrap();
    drop(host);
    let state = f.state.path();
    let reseal = |bytes: &[u8]| {
        age::decrypt(&scratch, bytes)
            .ok()
            .map(|opened| age::encrypt(&old.to_public(), &opened).unwrap())
    };
    for file in files(state) {
        if is_lock(&file) || in_backup(state, &file) {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        if file.file_name().is_some_and(|n| n == "feed.log") {
            let b64 = &base64::engine::general_purpose::STANDARD;
            let text: String = String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(|line| {
                    let sealed = b64.decode(line).unwrap();
                    reseal(&sealed).map_or_else(|| line.to_string(), |s| b64.encode(s)) + "\n"
                })
                .collect();
            std::fs::write(&file, text).unwrap();
        } else if let Some(sealed) = reseal(&bytes) {
            assert!(
                file.extension().is_none_or(|x| x != "tuple"),
                "a say writes no tuple"
            );
            std::fs::write(&file, sealed).unwrap();
        }
    }
    std::fs::write(&key_path, kept).unwrap();
    for (file, bytes) in headers(state) {
        age::decrypt(old, &bytes).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}

/// Whether any file (or feed line) in `copy`, opened with `old`, holds `text`.
fn copy_holds(copy: &Path, old: &age::x25519::Identity, text: &str) -> bool {
    use base64::Engine;
    files(copy).iter().any(|file| {
        let bytes = std::fs::read(file).unwrap();
        let mut sealed = vec![bytes.clone()];
        if file.file_name().is_some_and(|n| n == "feed.log") {
            sealed = String::from_utf8(bytes)
                .unwrap()
                .lines()
                .map(|l| base64::engine::general_purpose::STANDARD.decode(l).unwrap())
                .collect();
        }
        sealed
            .iter()
            .any(|s| age::decrypt(old, s).is_ok_and(|o| String::from_utf8_lossy(&o).contains(text)))
    })
}

#[test]
fn a_second_upgrade_with_the_hybrid_key_put_first_by_hand_copies_what_was_written_while_back() {
    let mut f = matching_fixture();
    activity(&f);
    let parked = park(&mut f);
    let old = older_shape(&f);
    let key_path = f.config.path().join("state.key");
    let state = f.state.path().to_path_buf();

    // 1. The upgrade: one copy.
    let classical = StateKey::load(&key_path).unwrap();
    drop(open_with(&f, &classical, Migration::Reseal).expect("the upgrade"));
    let first = backups(&state);
    assert_eq!(first.len(), 1);

    // 2. Back to the older release and its key, which writes a new entry.
    let moved_out = Scratch::new("moved-out");
    go_back_keeping_the_copy(&f, moved_out.path());
    write_while_back(&mut f, &old, "written-while-back");
    assert!(!copy_holds(&first[0], &old, "written-while-back"));

    // 3. The upgrade again, with a hybrid identity put first by hand.
    let hybrid = age::pq::Identity::generate();
    write_identities(&key_path, &[&hybrid, &old]);
    let key = StateKey::load(&key_path).unwrap();
    let host = open_with(&f, &key, Migration::Reseal).expect("the second upgrade");
    install(&mut f, host);
    drop(parked);
    assert_hybrid(&state, &hybrid);
    assert!(!state.join(ikigai_layers::at_rest::RESEAL_MARK).exists());
    let entries = source(
        &f.kernel,
        "urn:layer:talk:entries",
        &[],
        &Capability::root(),
    );
    assert!(entries.contains("written-while-back"), "{entries}");

    // The first copy is kept, and the newest one holds what was written while back.
    let copies = backups(&state);
    assert_eq!(copies.len(), 2, "{copies:?}");
    assert_eq!(copies[0], first[0]);
    assert!(
        copy_holds(&copies[1], &old, "written-while-back"),
        "the newest copy lacks the entry written while back"
    );
}

/// A run that stopped after its copy (ledger #5508): step one done (the key file copied and
/// upgraded), a copy of the state directory at `<state>/.before-hybrid-1/`, holding
/// everything when `full` and nothing when not (its contents moved back), the reseal's mark
/// naming it when `mark`, and the talk layer's entries sealed again to the hybrid identity
/// when `resealed`. Answers the old identity, the hybrid one and the copy.
fn stopped_after_its_copy(
    f: &Fixture,
    full: bool,
    mark: Option<&str>,
    resealed: bool,
) -> (age::x25519::Identity, age::pq::Identity, PathBuf) {
    let old = older_shape(f);
    let key_path = f.config.path().join("state.key");
    let key_copy = f.config.path().join("state.key.before-hybrid");
    std::fs::copy(&key_path, &key_copy).unwrap();
    #[cfg(unix)]
    set_mode(&key_copy, 0o600);
    let hybrid = age::pq::Identity::generate();
    write_identities(&key_path, &[&hybrid, &old]);
    let state = f.state.path().to_path_buf();
    let copy = state.join(format!("{}1", ikigai_layers::at_rest::BACKUP_PREFIX));
    if full {
        copy_tree(&state, &copy);
    } else {
        std::fs::create_dir_all(&copy).unwrap();
    }
    if let Some(name) = mark {
        std::fs::write(state.join(ikigai_layers::at_rest::RESEAL_MARK), name).unwrap();
    }
    if resealed {
        for entry in files(&state.join("talk/graphs")) {
            let opened = age::decrypt(&old, &std::fs::read(&entry).unwrap()).unwrap();
            std::fs::write(&entry, age::encrypt(&hybrid.to_public(), &opened).unwrap()).unwrap();
        }
    }
    (old, hybrid, copy)
}

/// Run the stopped upgrade again; check it finished and removed its mark, and answer the
/// copies of the state directory it left.
fn resume(f: &mut Fixture, hybrid: &age::pq::Identity) -> Vec<PathBuf> {
    let before = view_parked(f);
    let key = StateKey::load(f.config.path().join("state.key")).unwrap();
    let host = open_with(f, &key, Migration::Reseal).expect("the resumed upgrade");
    install(f, host);
    assert_eq!(view(f), before);
    let state = f.state.path();
    assert_hybrid(state, hybrid);
    assert!(
        !state.join(ikigai_layers::at_rest::RESEAL_MARK).exists(),
        "a finished reseal removes its mark"
    );
    backups(state)
}

/// What a reader saw of the fixture before it was parked, kept by the caller.
fn view_parked(f: &Fixture) -> Vec<String> {
    f.config
        .path()
        .join("view")
        .exists()
        .then(|| {
            std::fs::read_to_string(f.config.path().join("view"))
                .unwrap()
                .split('\u{1e}')
                .map(str::to_string)
                .collect()
        })
        .expect("the view before parking")
}

fn park_keeping_view(f: &mut Fixture) -> Scratch {
    std::fs::write(f.config.path().join("view"), view(f).join("\u{1e}")).unwrap();
    park(f)
}

#[test]
fn a_stopped_run_that_marked_its_copy_keeps_it_and_copies_nothing() {
    let mut f = matching_fixture();
    activity(&f);
    let parked = park_keeping_view(&mut f);
    let name = format!("{}1", ikigai_layers::at_rest::BACKUP_PREFIX);
    let (_, hybrid, copy) = stopped_after_its_copy(&f, true, Some(&name), true);
    assert_eq!(resume(&mut f, &hybrid), vec![copy]);
    drop(parked);
}

#[test]
fn a_mark_left_behind_when_going_back_does_not_stop_the_copy() {
    // The operator went back and left the mark, which names a full copy. Nothing in the state
    // is sealed to a hybrid identity, so no reseal is under way: it copies again.
    let mut f = matching_fixture();
    activity(&f);
    let parked = park_keeping_view(&mut f);
    let name = format!("{}1", ikigai_layers::at_rest::BACKUP_PREFIX);
    let (old, hybrid, first) = stopped_after_its_copy(&f, true, Some(&name), false);
    let copies = resume(&mut f, &hybrid);
    assert_eq!(copies.len(), 2, "{copies:?}");
    assert_eq!(copies[0], first);
    for (file, bytes) in headers(&copies[1]) {
        age::decrypt(&old, &bytes).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
    drop(parked);
}

#[test]
fn a_mark_naming_a_copy_that_is_gone_or_empty_copies_again() {
    for full in [false, true] {
        let mut f = matching_fixture();
        activity(&f);
        let parked = park_keeping_view(&mut f);
        // Empty: its contents were moved back. Full but not named: the mark was written
        // and the run stopped before its own copy was renamed into place.
        let mark = if full {
            format!("{}2", ikigai_layers::at_rest::BACKUP_PREFIX)
        } else {
            format!("{}1", ikigai_layers::at_rest::BACKUP_PREFIX)
        };
        let (old, hybrid, copy) = stopped_after_its_copy(&f, full, Some(&mark), false);
        let copies = resume(&mut f, &hybrid);
        assert_eq!(copies.len(), 2, "{copies:?}");
        assert_eq!(copies[0], copy);
        // The new copy is the state as the older release left it.
        for (file, bytes) in headers(&copies[1]) {
            age::decrypt(&old, &bytes).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        }
        drop(parked);
    }
}

#[test]
fn state_from_0_14_with_no_mark_keeps_a_stopped_runs_copy_and_otherwise_copies() {
    // A stopped 0.14.0 to 0.14.2 run that had sealed files again: only a run sealing them
    // again writes a hybrid file into state an older release wrote, so the copy is the first.
    let mut f = matching_fixture();
    activity(&f);
    let parked = park_keeping_view(&mut f);
    let (_, hybrid, copy) = stopped_after_its_copy(&f, true, None, true);
    assert_eq!(resume(&mut f, &hybrid), vec![copy]);
    drop(parked);

    // Nothing sealed again yet: a stopped run, or a second upgrade with the hybrid key put
    // first by hand? It cannot tell, so it copies: an extra copy is better than none.
    let mut f = matching_fixture();
    activity(&f);
    let parked = park_keeping_view(&mut f);
    let (_, hybrid, copy) = stopped_after_its_copy(&f, true, None, false);
    let copies = resume(&mut f, &hybrid);
    assert_eq!(copies.len(), 2, "{copies:?}");
    assert_eq!(copies[0], copy);
    drop(parked);

    // Files sealed again, but the only copy is an empty folder: not a copy, so it copies.
    let mut f = matching_fixture();
    activity(&f);
    let parked = park_keeping_view(&mut f);
    let (_, hybrid, copy) = stopped_after_its_copy(&f, false, None, true);
    let copies = resume(&mut f, &hybrid);
    assert_eq!(copies.len(), 2, "{copies:?}");
    assert_eq!(copies[0], copy);
    assert!(files(&copies[1]).len() > 1, "the new copy holds the state");
    drop(parked);
}
