//! `idempotency-key=` on `say` (ledger #4060, from the Sink idempotency research, ledger
//! #2770, ikigai-core `docs/research/sink-idempotency.md` section 5.2).
//!
//! The first test is that research's layers case, ported from its reproduction
//! (`docs/research/sink-idempotency/repro/`): a link that delivers the write and loses the
//! answer, and the retry a contract-respecting caller (`ikigai-throttle`'s `Retry`) makes.
//! Before this change the retry left two entries, since an append-only layer cannot remove a
//! duplicate later. Now it leaves one, and the retry's bytes equal the lost answer's.

// Every test here drives a layer host (ledger #1403: a participant build has none).
#![cfg(feature = "host")]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use common::*;
use futures::executor::block_on;
use ikigai_core::{
    Capability, Error, Kernel, Representation, Request, Resend, Resolution, Scope, Space, Verb,
};

const KEY: &str = "idempotency-key";

fn bobby() -> String {
    participant("bobby")
}

fn chris() -> String {
    participant("chris")
}

/// A link that delivers every request, and loses the answer of one when told to.
struct LossyLink<'a> {
    kernel: &'a Kernel,
    lose: AtomicBool,
    lost: Mutex<Vec<Vec<u8>>>,
}

impl<'a> LossyLink<'a> {
    fn new(kernel: &'a Kernel) -> Self {
        LossyLink {
            kernel,
            lose: AtomicBool::new(false),
            lost: Mutex::new(Vec::new()),
        }
    }

    fn lose_next(&self) {
        self.lose.store(true, Ordering::SeqCst);
    }

    fn send(&self, request: Request, cap: &Capability) -> Result<Representation, Error> {
        let answer = block_on(self.kernel.issue(request, cap));
        if self.lose.swap(false, Ordering::SeqCst) {
            if let Ok(repr) = &answer {
                self.lost.lock().unwrap().push(repr.bytes.clone());
            }
            return Err(Error::Timeout(
                "the link dropped after the request was delivered".into(),
            ));
        }
        answer
    }

    fn last_lost(&self) -> Vec<u8> {
        self.lost
            .lock()
            .unwrap()
            .last()
            .expect("a lost answer")
            .clone()
    }
}

/// Whether the endpoint's contract says THIS call may be sent again.
fn resend_declared_safe(space: &dyn Space, request: &Request) -> bool {
    let meta = Request::new(Verb::Meta, request.target.clone());
    let Resolution::Hit(resolved) = space.resolve(&meta, &Scope::empty()) else {
        panic!("unresolved {}", request.target)
    };
    resolved
        .endpoint
        .describe()
        .action_specs()
        .into_iter()
        .find(|a| a.verb == request.verb)
        .is_some_and(|a| a.resend_is_safe(|name| request.args.contains_key(name)))
}

/// What `ikigai-throttle`'s `Retry` re-sends, and no more: a transient failure is sent again
/// only when the contract declares this call's resend safe.
fn contract_send(
    link: &LossyLink<'_>,
    space: &dyn Space,
    request: &Request,
    cap: &Capability,
) -> (Result<Representation, Error>, usize) {
    let safe = resend_declared_safe(space, request);
    let mut attempts = 0;
    loop {
        attempts += 1;
        match link.send(request.clone(), cap) {
            Err(e) if e.is_transient() && safe && attempts < 3 => continue,
            other => return (other, attempts),
        }
    }
}

fn keyed_say(layer: &str, content: &str, key: &str, extra: &[(&str, &str)]) -> Request {
    let mut args = vec![("content", content), (KEY, key)];
    args.extend_from_slice(extra);
    request(Verb::Sink, &format!("urn:layer:{layer}:say"), &args)
}

fn send(kernel: &Kernel, request: Request, cap: &Capability) -> Result<String, Error> {
    block_on(kernel.issue(request, cap)).map(|r| text(&r))
}

fn copies(kernel: &Kernel, layer: &str, body: &str, who: &str) -> usize {
    source(
        kernel,
        &format!("urn:layer:{layer}:entries"),
        &[],
        &member(who),
    )
    .matches(body)
    .count()
}

#[test]
fn a_lost_answer_retried_under_a_key_is_one_entry_and_the_first_answer() {
    let f = fixture();
    let space = root_over(&f.host);
    let kernel = kernel_from(space.clone());
    let link = LossyLink::new(&kernel);
    let say = keyed_say("talk", &message("repro-say-55d1"), "retry-7f3a", &[]);
    assert!(
        resend_declared_safe(&*space, &say),
        "say declares a resend safe under idempotency-key="
    );

    link.lose_next();
    let (answer, attempts) = contract_send(&link, &*space, &say, &member(&bobby()));
    let answer = answer.expect("the keyed retry succeeds");
    assert_eq!(attempts, 2);
    assert_eq!(
        answer.bytes,
        link.last_lost(),
        "the retry answers the lost answer byte for byte"
    );
    assert_eq!(copies(&kernel, "talk", "repro-say-55d1", &bobby()), 1);
    // And it was logged once.
    let feed = source(
        &kernel,
        "urn:layer:talk:feed",
        &[("after", "0")],
        &member(&bobby()),
    );
    assert_eq!(feed.lines().count(), 1, "{feed}");
}

#[test]
fn without_a_key_say_is_not_declared_resend_safe() {
    let f = fixture();
    let space = root_over(&f.host);
    let plain = request(
        Verb::Sink,
        "urn:layer:talk:say",
        &[("content", &message("plain"))],
    );
    assert!(!resend_declared_safe(&*space, &plain));
}

#[test]
fn the_contract_names_the_key_and_publishes_the_window() {
    let f = fixture();
    let space = root_over(&f.host);
    let meta = Request::new(
        Verb::Meta,
        ikigai_core::Iri::parse("urn:layer:talk:say").unwrap(),
    );
    let Resolution::Hit(resolved) = space.resolve(&meta, &Scope::empty()) else {
        panic!("unresolved say")
    };
    let description = resolved.endpoint.describe();
    description.validate().expect("a valid description");
    let sink = description
        .action_specs()
        .into_iter()
        .find(|a| a.verb == Verb::Sink)
        .expect("a Sink action");
    assert_eq!(sink.resend, Some(Resend::Key(KEY.into())));
    assert_eq!(sink.resend_window_secs, Some(24 * 60 * 60));
    assert!(sink.inputs.iter().any(|i| i.name == KEY));
}

#[test]
fn the_json_face_replays_byte_for_byte() {
    let f = fixture();
    let say = keyed_say(
        "talk",
        &message("json"),
        "k:json",
        &[("as", "application/json")],
    );
    let first = send(&f.kernel, say.clone(), &member(&bobby())).unwrap();
    let again = send(&f.kernel, say, &member(&bobby())).unwrap();
    assert_eq!(first, again);
    assert_eq!(copies(&f.kernel, "talk", "\"json\"", &bobby()), 1);
}

#[test]
fn a_key_reused_for_a_different_request_is_refused() {
    let f = fixture();
    let cap = member(&bobby());
    send(
        &f.kernel,
        keyed_say("talk", &message("first"), "k-1", &[]),
        &cap,
    )
    .unwrap();
    let refused = send(
        &f.kernel,
        keyed_say("talk", &message("second"), "k-1", &[]),
        &cap,
    );
    match refused {
        Err(Error::InvalidArgument { name, detail }) => {
            assert_eq!(name, KEY);
            assert!(
                detail.contains("`k-1` was used for a different request"),
                "{detail}"
            );
        }
        other => panic!("expected a refused key, got {other:?}"),
    }
    // The same content in another face is a different request too.
    let other_face = send(
        &f.kernel,
        keyed_say(
            "talk",
            &message("first"),
            "k-1",
            &[("as", "application/json")],
        ),
        &cap,
    );
    assert!(
        matches!(other_face, Err(Error::InvalidArgument { ref name, .. }) if name == KEY),
        "{other_face:?}"
    );
    assert_eq!(copies(&f.kernel, "talk", "second", &bobby()), 0);
}

#[test]
fn a_key_is_scoped_to_its_principal_and_its_layer() {
    let f = fixture();
    let say = keyed_say("talk", &message("shared"), "k-same", &[]);
    let a = send(&f.kernel, say.clone(), &member(&bobby())).unwrap();
    let b = send(&f.kernel, say, &member(&chris())).unwrap();
    assert_ne!(a, b, "another principal's token is its own");
    assert_eq!(copies(&f.kernel, "talk", "shared", &bobby()), 2);
    // The same token and principal on another layer is another resource's.
    let c = send(
        &f.kernel,
        keyed_say("talk-bobby", &message("shared"), "k-same", &[]),
        &member(&bobby()),
    )
    .unwrap();
    assert!(c.starts_with("urn:layer:talk-bobby:entry:"), "{c}");
}

#[test]
fn the_record_survives_a_restart() {
    let mut f = fixture();
    let say = keyed_say("talk", &message("durable"), "k-durable", &[]);
    let first = send(&f.kernel, say.clone(), &member(&bobby())).unwrap();
    f.reopen();
    let again = send(&f.kernel, say, &member(&bobby())).unwrap();
    assert_eq!(first, again);
    assert_eq!(copies(&f.kernel, "talk", "durable", &bobby()), 1);
}

#[test]
fn the_record_is_not_part_of_the_entry() {
    let f = fixture();
    let iri = send(
        &f.kernel,
        keyed_say("talk", &message("quiet"), "k-quiet", &[]),
        &member(&bobby()),
    )
    .unwrap();
    let entry = source(&f.kernel, &iri, &[], &member(&chris()));
    assert!(!entry.contains("k-quiet"), "{entry}");
    let entries = source(&f.kernel, "urn:layer:talk:entries", &[], &member(&chris()));
    assert!(!entries.contains("k-quiet"), "{entries}");
}

#[test]
fn a_refused_say_records_nothing() {
    let f = fixture();
    let cap = member(&bobby());
    // Not admitted (no ik:body): InvalidArgument, before anything is stored.
    let bad = format!("@prefix ik: <{IK}> .\n<urn:layer:new> a ik:Message .\n");
    assert!(send(&f.kernel, keyed_say("talk", &bad, "k-r", &[]), &cap).is_err());
    // So the token is free for another request.
    send(
        &f.kernel,
        keyed_say("talk", &message("fine"), "k-r", &[]),
        &cap,
    )
    .unwrap();
    // A Denied one (a principal that is no participant) records nothing either.
    let stranger = cap_for_talk("urn:collab:participant:nobody");
    assert!(matches!(
        send(
            &f.kernel,
            keyed_say("talk", &message("x"), "k-d", &[]),
            &stranger
        ),
        Err(Error::Denied(_))
    ));
    send(
        &f.kernel,
        keyed_say("talk", &message("y"), "k-d", &[]),
        &cap,
    )
    .unwrap();
}

fn cap_for_talk(principal: &str) -> Capability {
    cap(
        principal,
        &[
            "urn:cap:layer:read:talk",
            "urn:cap:layer:feed:talk",
            "urn:cap:layer:say:talk",
        ],
    )
}

#[test]
fn a_malformed_key_is_refused_by_name() {
    let f = fixture();
    for bad in ["", "has space", "slash/no", &"k".repeat(257)] {
        match send(
            &f.kernel,
            keyed_say("talk", &message("m"), bad, &[]),
            &member(&bobby()),
        ) {
            Err(Error::InvalidArgument { name, .. }) => assert_eq!(name, KEY, "{bad:?}"),
            other => panic!("{bad:?}: expected a refused key, got {other:?}"),
        }
    }
    assert_eq!(copies(&f.kernel, "talk", "\"m\"", &bobby()), 0);
    send(
        &f.kernel,
        keyed_say("talk", &message("m"), &"k".repeat(256), &[]),
        &member(&bobby()),
    )
    .unwrap();
}

#[test]
fn a_key_after_its_window_is_a_new_request() {
    let f = fixture();
    let cap = member(&bobby());
    let say = keyed_say("talk", &message("late"), "k-late", &[]);
    let first = send(&f.kernel, say.clone(), &cap).unwrap();
    // A kernel whose clock reads a day and a second later.
    let later = ikigai_core::Kernel::with_meta_renderer(
        root_over(&f.host),
        std::sync::Arc::new(ikigai_vocab::TurtleRenderer),
    )
    .with_clock(std::sync::Arc::new(LaterClock));
    let second = send(&later, say, &cap).unwrap();
    assert_ne!(first, second);
    assert_eq!(copies(&f.kernel, "talk", "late", &bobby()), 2);
}

struct LaterClock;

impl ikigai_core::Clock for LaterClock {
    fn now(&self) -> ikigai_core::Time {
        // TickingClock starts at 2026-10-10T00:00:00Z; a test makes few writes.
        ikigai_core::Time::from_millis(1_791_590_400_000 + 24 * 3600 * 1000 + 60_000)
    }
}

#[test]
fn a_replayed_say_keeps_entries_cached() {
    let f = fixture();
    let cap = member(&bobby());
    let entries = request(Verb::Source, "urn:layer:talk:entries", &[]);
    let say = keyed_say("talk", &message("cached"), "k-cache", &[]);
    block_on(f.kernel.issue(entries.clone(), &cap)).unwrap();
    assert!(f.kernel.is_cached(&entries, &cap));
    send(&f.kernel, say.clone(), &cap).unwrap();
    assert!(
        !f.kernel.is_cached(&entries, &cap),
        "the first say cuts entries"
    );
    block_on(f.kernel.issue(entries.clone(), &cap)).unwrap();
    assert!(f.kernel.is_cached(&entries, &cap));
    send(&f.kernel, say, &cap).unwrap();
    assert!(
        f.kernel.is_cached(&entries, &cap),
        "a replay keeps entries cached"
    );
}

#[test]
fn a_conflicting_key_keeps_entries_cached() {
    let f = fixture();
    let cap = member(&bobby());
    let entries = request(Verb::Source, "urn:layer:talk:entries", &[]);
    send(
        &f.kernel,
        keyed_say("talk", &message("first"), "k-conflict", &[]),
        &cap,
    )
    .unwrap();
    block_on(f.kernel.issue(entries.clone(), &cap)).unwrap();
    assert!(f.kernel.is_cached(&entries, &cap));
    assert!(send(
        &f.kernel,
        keyed_say("talk", &message("other"), "k-conflict", &[]),
        &cap
    )
    .is_err());
    assert!(f.kernel.is_cached(&entries, &cap));
}

#[test]
fn a_replay_before_the_first_say_returns_sees_the_write() {
    use std::sync::{mpsc, Arc};
    use std::time::Duration;
    let f = fixture();
    let cap = member(&bobby());
    let entries = request(Verb::Source, "urn:layer:talk:entries", &[]);
    let say = keyed_say("talk", &message("in flight"), "k-flight", &[]);
    assert!(!text(&block_on(f.kernel.issue(entries.clone(), &cap)).unwrap()).contains("in flight"));
    assert!(f.kernel.is_cached(&entries, &cap));
    let (bumped, on_bump) = mpsc::channel();
    let (go, on_go) = mpsc::channel();
    let on_go = Mutex::new(on_go);
    f.host.notify().pause_after_bump(Some(Arc::new(move || {
        bumped.send(()).unwrap();
        on_go
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(20))
            .unwrap();
    })));
    std::thread::scope(|s| {
        let first_say = say.clone();
        let kernel = &f.kernel;
        let writer_cap = &cap;
        let writer = s.spawn(move || send(kernel, first_say, writer_cap));
        on_bump.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(!writer.is_finished());
        assert_eq!(
            source(&f.kernel, "urn:layer:talk:feed", &[("after", "0")], &cap)
                .lines()
                .count(),
            1,
            "the event is already visible"
        );
        assert!(
            !f.kernel.is_cached(&entries, &cap),
            "reveal cuts before the event is visible"
        );
        let replay = send(&f.kernel, say, &cap).unwrap();
        let read = text(&block_on(f.kernel.issue(entries.clone(), &cap)).unwrap());
        assert!(read.contains("in flight"), "{read}");
        assert!(f.kernel.is_cached(&entries, &cap));
        f.host.notify().pause_after_bump(None);
        go.send(()).unwrap();
        assert_eq!(writer.join().unwrap().unwrap(), replay);
    });
}

#[test]
fn a_recorded_failure_keeps_entries_cached() {
    use base64::Engine;
    use ikigai_core::idempotency::{Replay, ReplayOutcome};
    let mut f = fixture();
    let cap = member(&bobby());
    let say = keyed_say("talk", &message("failure record"), "k-failure", &[]);
    let iri = send(&f.kernel, say.clone(), &cap).unwrap();
    let id = iri.rsplit(':').next().unwrap().trim();
    let path = f
        .state
        .path()
        .join("talk/graphs/bobby")
        .join(format!("{id}.ttl"));
    let contents =
        String::from_utf8(unsealed(f.config.path(), &std::fs::read(&path).unwrap())).unwrap();
    let (line, turtle) = contents.split_once('\n').unwrap();
    let encoded = line.strip_prefix("#ik:replay ").unwrap();
    let mut record = Replay::from_bytes(
        &base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap(),
    )
    .unwrap();
    // A synthetic record covers the failure branch; today say records successes only.
    record.outcome = ReplayOutcome::Conflict("recorded failure".into());
    let contents = format!(
        "#ik:replay {}\n{turtle}",
        base64::engine::general_purpose::STANDARD.encode(record.to_bytes())
    );
    std::fs::write(path, sealed(f.config.path(), contents.as_bytes())).unwrap();
    f.reopen();
    let entries = request(Verb::Source, "urn:layer:talk:entries", &[]);
    block_on(f.kernel.issue(entries.clone(), &cap)).unwrap();
    assert!(f.kernel.is_cached(&entries, &cap));
    assert!(
        matches!(send(&f.kernel, say, &cap), Err(Error::Conflict(ref detail)) if detail == "recorded failure")
    );
    assert!(f.kernel.is_cached(&entries, &cap));
}

#[test]
fn a_replay_writes_no_feed_event_and_does_not_wake_a_waiter() {
    use futures::task::{waker, ArcWake};
    use std::future::Future;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    struct Wakes(AtomicUsize);
    impl ArcWake for Wakes {
        fn wake_by_ref(arc: &Arc<Self>) {
            arc.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let f = fixture();
    let cap = member(&bobby());
    let say = keyed_say("talk", &message("quiet replay"), "k-wait", &[]);
    send(&f.kernel, say.clone(), &cap).unwrap();
    let feed = request(
        Verb::Source,
        "urn:layer:talk:feed",
        &[("after", "1"), ("wait", "60")],
    );
    let mut waiting = std::pin::pin!(f.kernel.issue(feed, &cap));
    let wakes = Arc::new(Wakes(AtomicUsize::new(0)));
    let waker = waker(wakes.clone());
    assert!(matches!(
        waiting.as_mut().poll(&mut Context::from_waker(&waker)),
        Poll::Pending
    ));
    assert_eq!(f.host.notify().parked(), 1);
    send(&f.kernel, say, &cap).unwrap();
    assert_eq!(wakes.0.load(Ordering::SeqCst), 0);
    assert_eq!(f.host.notify().parked(), 1);
    assert_eq!(
        source(&f.kernel, "urn:layer:talk:feed", &[("after", "0")], &cap)
            .lines()
            .count(),
        1
    );
}

#[test]
fn an_expired_key_is_a_new_say_and_cuts_entries() {
    use std::sync::{atomic::AtomicU64, Arc};
    struct Clock(AtomicU64);
    impl ikigai_core::Clock for Clock {
        fn now(&self) -> ikigai_core::Time {
            ikigai_core::Time::from_millis(self.0.load(Ordering::SeqCst))
        }
    }
    let mut f = fixture();
    let start = 1_791_590_400_000;
    let clock = Arc::new(Clock(AtomicU64::new(start)));
    f.kernel = kernel_over(&f.host).with_clock(clock.clone());
    let cap = member(&bobby());
    let entries = request(Verb::Source, "urn:layer:talk:entries", &[]);
    let say = keyed_say("talk", &message("expired"), "k-expired", &[]);
    let first = send(&f.kernel, say.clone(), &cap).unwrap();
    block_on(f.kernel.issue(entries.clone(), &cap)).unwrap();
    assert!(f.kernel.is_cached(&entries, &cap));
    clock
        .0
        .store(start + 24 * 3600 * 1000 + 1, Ordering::SeqCst);
    let second = send(&f.kernel, say, &cap).unwrap();
    assert_ne!(first, second);
    assert!(!f.kernel.is_cached(&entries, &cap));
    assert_eq!(copies(&f.kernel, "talk", "expired", &bobby()), 2);
}
