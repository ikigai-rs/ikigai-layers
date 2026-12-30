//! What the feed announces can be read at once (ledger #5495). A write logs its event and wakes
//! the feed's waiting readers before it returns, and the kernel cuts the write's own thread
//! only after it returns; a reader woken in between that read a cached answer from before the
//! write, and moved its position to the announced number, missed the write for good.
//!
//! Each test holds a write right after its bump ([`Notify::pause_after_bump`], a pause only
//! tests turn on), so the read it issues there is issued, deterministically, after the
//! announcement and before the write returns.
#![cfg(feature = "host")]
mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use ikigai_core::{Capability, Clock, Iri, Request, Time, Verb};

const WAIT: Duration = Duration::from_secs(20);

/// Run `write` on its own thread, held after each of its bumps. Once the feed at `feed` shows
/// an event after `after` (or, with no `feed`, at the first bump: a settle logs no event, but
/// its bump wakes a lease loop), run `read` while the write is still held, then let it go:
/// what `read` answered, and the write's own result.
fn read_when_announced<T, W: Send>(
    f: &Fixture,
    feed: Option<&str>,
    after: u64,
    cap: &Capability,
    write: impl FnOnce() -> W + Send,
    read: impl Fn() -> T,
) -> (T, W) {
    let (bumped, on_bump) = mpsc::channel::<()>();
    let (go, on_go) = mpsc::channel::<()>();
    let (bumped, on_go) = (Mutex::new(bumped), Mutex::new(on_go));
    f.host.notify().pause_after_bump(Some(Arc::new(move || {
        let _ = bumped.lock().unwrap().send(());
        let _ = on_go.lock().unwrap().recv_timeout(WAIT);
    })));
    let answer = std::thread::scope(|s| {
        let writer = s.spawn(write);
        let seen = loop {
            on_bump
                .recv_timeout(WAIT)
                .expect("the write bumps the feed");
            let Some(feed) = feed else {
                break read();
            };
            let events = text(
                &issue(
                    &f.kernel,
                    Verb::Source,
                    feed,
                    &[("after", &after.to_string())],
                    cap,
                )
                .unwrap(),
            );
            if !events.trim().is_empty() {
                break read();
            }
            go.send(()).unwrap();
        };
        f.host.notify().pause_after_bump(None);
        let _ = go.send(());
        (seen, writer.join().unwrap())
    });
    answer
}

fn entries(f: &Fixture, after: &str, cap: &Capability) -> String {
    source(
        &f.kernel,
        "urn:layer:talk:entries",
        &[("after", after)],
        cap,
    )
}

#[test]
fn what_the_feed_announces_is_in_the_entries() {
    let f = fixture();
    let me = participant("bobby");
    let cap = member(&me);
    for n in 0..5u64 {
        let after = n.to_string();
        assert!(!entries(&f, &after, &cap).contains("round"), "nothing yet");
        let (read, said) = read_when_announced(
            &f,
            Some("urn:layer:talk:feed"),
            n,
            &cap,
            || say(&f.kernel, "talk", &me, &message(&format!("round {n}"))),
            || entries(&f, &after, &cap),
        );
        said.unwrap();
        assert!(
            read.contains(&format!("round {n}")),
            "round {n}: the feed announced an entry that `entries after={n}` did not return: \
             {read}"
        );
    }
}

#[test]
fn reads_are_still_cached_between_writes() {
    let f = fixture();
    let me = participant("bobby");
    let cap = member(&me);
    let read = || {
        Request::new(Verb::Source, Iri::parse("urn:layer:talk:entries").unwrap())
            .with_arg("after", ikigai_core::ArgRef::Inline(b"0".to_vec()))
    };
    let issue_read = || text(&futures::executor::block_on(f.kernel.issue(read(), &cap)).unwrap());
    assert!(!f.kernel.is_cached(&read(), &cap));
    let first = issue_read();
    assert!(f.kernel.is_cached(&read(), &cap), "the first read is kept");
    assert_eq!(issue_read(), first, "the second is served from the cache");
    say(&f.kernel, "talk", &me, &message("between")).unwrap();
    assert!(!f.kernel.is_cached(&read(), &cap), "a write ends it");
    assert!(issue_read().contains("between"));
    assert!(
        f.kernel.is_cached(&read(), &cap),
        "and the next read is kept again"
    );
}

// ---- the tuplespace --------------------------------------------------------------------

const MINUTE: u64 = 60_000;
const START: u64 = 1_791_590_400_000;

struct ManualClock(AtomicU64);
impl Clock for ManualClock {
    fn now(&self) -> Time {
        Time::from_millis(self.0.load(Ordering::SeqCst))
    }
}

/// The task layer with `lease_max = "1h"`, over a clock the test moves.
fn leased() -> (Fixture, Arc<ManualClock>) {
    let mut f = fixture();
    let path = f.config.path().join("layers/tasks-bobby.toml");
    let definition = std::fs::read_to_string(&path).unwrap();
    f.config.write(
        "layers/tasks-bobby.toml",
        &format!("{definition}lease_max = \"1h\"\n"),
    );
    f.reopen();
    let clock = Arc::new(ManualClock(AtomicU64::new(START)));
    f.kernel = kernel_over(&f.host).with_clock(clock.clone());
    (f, clock)
}

const TASK_FEED: &str = "urn:layer:tasks-bobby:feed";

fn last_seq(f: &Fixture) -> u64 {
    source(
        &f.kernel,
        TASK_FEED,
        &[("after", "0")],
        &tasker(&bobby_gonk()),
    )
    .lines()
    .count() as u64
}

fn pending(f: &Fixture) -> String {
    source(&f.kernel, TUPLES, &[], &tasker(&bobby_gonk()))
}

fn receipt_of(f: &Fixture, subject: &str) -> String {
    let listed: serde_json::Value = serde_json::from_str(&source(
        &f.kernel,
        TUPLES,
        &[("state", "taken"), ("as", "application/json")],
        &tasker(&bobby_gonk()),
    ))
    .unwrap();
    listed["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|r| r["subject"] == subject)
        .map(|r| r["receipt"].as_str().unwrap().to_string())
        .unwrap_or_else(|| panic!("no receipt of {subject}: {listed}"))
}

fn take_leased(f: &Fixture, subject: &str) {
    issue(
        &f.kernel,
        Verb::Delete,
        TUPLES,
        &[("tuple", subject), ("lease", "10m")],
        &tasker(&bobby_gonk()),
    )
    .unwrap();
}

/// One tuplespace write, and what a read issued once the feed announces it must show.
#[test]
fn what_the_feed_announces_of_a_tuplespace_can_be_read() {
    let subject = offer_iri("a");
    let reader = tasker(&bobby_gonk());
    // (what, the state before, the write, a read and whether it shows the write)
    type Write = fn(&Fixture, &Arc<ManualClock>, &str);
    type Check = fn(&Fixture, &str) -> (String, bool);
    let cases: [(&str, Write, Write, Check); 4] = [
        (
            "out",
            |_, _, _| {},
            |f, _, _| {
                out(&f.kernel, &gonk(), &offer("a")).unwrap();
            },
            |f, subject| {
                let read = pending(f);
                let shown = read.contains(subject);
                (read, shown)
            },
        ),
        (
            "take",
            |f, _, _| {
                out(&f.kernel, &gonk(), &offer("a")).unwrap();
            },
            |f, _, subject| take_leased(f, subject),
            |f, subject| {
                let read = pending(f);
                let shown = !read.contains(subject);
                (read, shown)
            },
        ),
        (
            "settle",
            |f, _, subject| {
                out(&f.kernel, &gonk(), &offer("a")).unwrap();
                take_leased(f, subject);
            },
            |f, _, subject| {
                let receipt = receipt_of(f, subject);
                issue(
                    &f.kernel,
                    Verb::Sink,
                    &receipt,
                    &[("settle", "done")],
                    &tasker(&bobby_gonk()),
                )
                .unwrap();
            },
            |f, subject| {
                let read = source(
                    &f.kernel,
                    TUPLES,
                    &[("state", "taken"), ("as", "application/json")],
                    &tasker(&bobby_gonk()),
                );
                let receipt = receipt_of(f, subject);
                let one = source(&f.kernel, &receipt, &[], &tasker(&bobby_gonk()));
                let shown = one.contains("\"done\"") && read.contains("done");
                (format!("{read}\n{one}"), shown)
            },
        ),
        (
            "a lapsed lease",
            |f, _, subject| {
                out(&f.kernel, &gonk(), &offer("a")).unwrap();
                take_leased(f, subject);
            },
            |f, clock, _| {
                clock.0.store(START + 10 * MINUTE, Ordering::SeqCst);
                futures::executor::block_on(f.host.sweep_leases(clock.now())).unwrap();
            },
            |f, subject| {
                let read = pending(f);
                let shown = read.contains(subject);
                (read, shown)
            },
        ),
    ];
    let mut missed = Vec::new();
    for (what, before, write, check) in cases {
        let (f, clock) = leased();
        before(&f, &clock, &subject);
        let after = last_seq(&f);
        // Every read the check makes is cached now, from before the write.
        let (_, shown) = check(&f, &subject);
        assert!(!shown, "{what}: not before the write");
        // A settle logs no event: its bump is what a lease loop wakes on.
        let feed = (what != "settle").then_some(TASK_FEED);
        let ((read, shown), ()) = read_when_announced(
            &f,
            feed,
            after,
            &reader,
            || write(&f, &clock, &subject),
            || check(&f, &subject),
        );
        if !shown {
            missed.push(format!("{what}: {read}"));
        }
    }
    assert!(
        missed.is_empty(),
        "announced (or signaled), and a read issued then did not show it:\n{}",
        missed.join("\n")
    );
}

#[test]
fn only_a_writer_marks_a_layer_changed() {
    let f = fixture();
    let me = participant("bobby");
    let reader = cap(&me, &["urn:cap:layer:read:talk"]);
    let refused = issue(
        &f.kernel,
        Verb::Sink,
        "urn:layer:talk:changed",
        &[],
        &reader,
    )
    .unwrap_err();
    assert!(
        matches!(refused, ikigai_core::Error::Denied(_)),
        "{refused:?}"
    );
    let delete = issue(
        &f.kernel,
        Verb::Delete,
        "urn:layer:talk:changed",
        &[],
        &member(&me),
    );
    assert!(delete.is_err(), "a channel's changed answers a Sink only");
    let allowed = issue(
        &f.kernel,
        Verb::Sink,
        "urn:layer:talk:changed",
        &[],
        &member(&me),
    )
    .unwrap();
    assert!(allowed.bytes.is_empty());
}
