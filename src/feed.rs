//! A layer's feed: an append-only log with a GAPLESS sequence, and the waiting that lets a
//! follower park until something happens instead of polling.
//!
//! One file per layer, `<state>/{layer}/feed.log`, one event per line, each line sealed at
//! rest on its own ([`crate::at_rest`]: `base64(age(event))`) over the event's text:
//!
//! ```text
//! {seq}\t{time}\t{kind}\t{iri}\t{by}
//! ```
//!
//! A `sweep` line adds `\t{count}\t{before}`: a committed retention batch, replayed
//! after interruption. Its IRI names the layer, never a tuple.
//!
//! `seq` starts at 1 and every event is the previous one plus one, assigned under the
//! layer's write lock by the verb that wrote it, so a follower that resumes after the last
//! number it saw cannot miss an event, and a gap is a defect rather than a quiet hour.
//! Lines are written whole and synced; a torn last line (a crash mid-write) is dropped on
//! the next open, because the event it began was never acknowledged.
//!
//! **A sequence number is spent once a write that carries it is stored**, whether or not its
//! event reached the log (ledger #1218). A write stores first and logs second, so an append
//! that fails leaves an event the log OWES: [`FeedLog::owe`] keeps it, the next number handed
//! out ([`FeedLog::next`]) is past it, and [`FeedLog::settle`] logs it, in order, before any
//! later event. A layer whose log cannot be written takes no further writes until it can,
//! and a host that stops first logs the stored write when it next opens, from the record.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::at_rest::{self, Sealer};

/// The longest `wait=` a feed read may ask for, in seconds (defined in [`crate::time`], where a
/// participant built without the host links it too).
pub use crate::time::MAX_WAIT_SECS;

/// The most events one feed answer carries. A follower reads again after the last
/// sequence number it received; the sequence is gapless, so paging loses nothing.
pub const MAX_EVENTS: usize = 1000;

/// A committed expiration batch. Only aggregate data, never receipt or tuple contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sweep {
    /// Number of receipts selected for deletion.
    pub count: u64,
    /// Delete takes strictly older than this UTC timestamp.
    pub before: String,
}

/// One event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Event {
    /// Aggregate retention data, present only for a `sweep` event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<Sweep>,
    /// Its place in the layer's feed, from 1, gapless.
    pub seq: u64,
    /// When, as `xsd:dateTime` (the kernel clock).
    pub time: String,
    /// What happened: `say` (channel), `out`, `taken` or `sweep` (tuplespace).
    pub kind: String,
    /// What it happened to: an entry's IRI for `say`, a tuple's subject for `out` and
    /// `taken`, and the layer IRI for `sweep`.
    pub iri: String,
    /// Who did it: the principal, or `urn:layers:retention` for a sweep.
    pub by: String,
}

impl Event {
    /// A feed line for participants; sweep fields are labeled in words.
    pub fn plain(&self) -> String {
        let mut text = format!(
            "{} {} {} {} {}",
            self.seq, self.time, self.kind, self.iri, self.by
        );
        if let Some(sweep) = &self.sweep {
            text.push_str(&format!(" count={} before={}", sweep.count, sweep.before));
        }
        text.push('\n');
        text
    }

    fn line(&self) -> String {
        let mut line = format!(
            "{}\t{}\t{}\t{}\t{}",
            self.seq, self.time, self.kind, self.iri, self.by
        );
        if let Some(sweep) = &self.sweep {
            line.push_str(&format!("\t{}\t{}", sweep.count, sweep.before));
        }
        line
    }

    fn parse(line: &str) -> Option<Event> {
        let mut parts = line.split('\t');
        let mut event = Event {
            sweep: None,
            seq: parts.next()?.parse().ok()?,
            time: parts.next()?.to_string(),
            kind: parts.next()?.to_string(),
            iri: parts.next()?.to_string(),
            by: parts.next()?.to_string(),
        };
        if event.kind == "sweep" {
            event.sweep = Some(Sweep {
                count: parts.next()?.parse().ok()?,
                before: parts.next()?.to_string(),
            });
        }
        parts.next().is_none().then_some(event)
    }
}

/// One layer's feed, held open for appending.
pub struct FeedLog {
    path: PathBuf,
    /// How its lines are sealed and opened.
    sealer: Sealer,
    events: Vec<Event>,
    /// The bytes of the whole, logged events: where the next line goes, whatever a failed
    /// append left after it.
    len: u64,
    /// Events whose writes are stored but whose lines are not logged yet, in order.
    owed: Vec<Event>,
}

impl FeedLog {
    /// Open (or create) the log at `path`, opening every line with `sealer`, checking that it
    /// is gapless from 1.
    pub fn open(path: &Path, sealer: &Sealer) -> Result<FeedLog, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        // A torn last line was never acknowledged: drop it, so the next append starts on
        // a line of its own.
        let whole = match text.rfind('\n') {
            Some(end) => &text[..=end],
            None => "",
        };
        if whole.len() != text.len() {
            let file = OpenOptions::new()
                .write(true)
                .open(path)
                .map_err(|e| format!("open {}: {e}", path.display()))?;
            file.set_len(whole.len() as u64)
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("truncate the torn tail of {}: {e}", path.display()))?;
        }
        let mut events = Vec::new();
        for (n, sealed) in whole.lines().enumerate() {
            let line = sealer
                .open_line(sealed)
                .map_err(|why| format!("line {}: {}", n + 1, why.about(path)))?;
            let event = Event::parse(&line)
                .ok_or_else(|| format!("{}:{}: not a feed event", path.display(), n + 1))?;
            if event.seq != n as u64 + 1 {
                return Err(format!(
                    "{}:{}: sequence {} where {} was due: the feed is not gapless",
                    path.display(),
                    n + 1,
                    event.seq,
                    n + 1
                ));
            }
            events.push(event);
        }
        Ok(FeedLog {
            path: path.to_path_buf(),
            sealer: sealer.clone(),
            events,
            len: whole.len() as u64,
            owed: Vec::new(),
        })
    }

    /// The last sequence number logged (0 for an empty feed).
    pub fn last(&self) -> u64 {
        self.events.len() as u64
    }

    /// The sequence number the next write carries: past every logged event AND every owed
    /// one, so a number a stored write holds is never handed out twice.
    pub fn next(&self) -> u64 {
        self.last() + self.owed.len() as u64 + 1
    }

    /// Whether events are owed (stored writes the log does not list yet).
    pub fn owes(&self) -> bool {
        !self.owed.is_empty()
    }

    /// The first owed event: the stored write the log must list before anything later.
    pub fn first_owed(&self) -> Option<&Event> {
        self.owed.first()
    }

    /// Append the event numbered `last() + 1`, synced before it is acknowledged. The line
    /// goes after the last whole event, over anything a failed append left behind.
    ///
    /// On an error nothing is logged: the caller undoes its write, or [`owe`](Self::owe)s
    /// the event.
    ///
    /// # Panics
    /// If an event is owed (it must be [`settle`](Self::settle)d first), or if `event.seq`
    /// is not the next number: the caller took it under the layer's write lock from
    /// [`next`](Self::next), so either is a bug in this crate.
    pub fn append(&mut self, event: Event) -> Result<(), String> {
        assert!(self.owed.is_empty(), "an owed event is logged first");
        self.write(event)
    }

    fn write(&mut self, event: Event) -> Result<(), String> {
        assert_eq!(event.seq, self.last() + 1, "a feed is gapless");
        let line = self.sealer.seal_line(&event.line())? + "\n";
        let written = at_rest::private_file()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&self.path)
            .and_then(|mut file| {
                file.set_len(self.len)?;
                file.seek(SeekFrom::Start(self.len))?;
                file.write_all(line.as_bytes())?;
                file.sync_data()
            });
        if let Err(e) = written {
            // Best effort: leave no part of the line that was never acknowledged. The next
            // append truncates to the same length anyway.
            if let Ok(file) = OpenOptions::new().write(true).open(&self.path) {
                let _ = file.set_len(self.len);
            }
            return Err(format!("append to {}: {e}", self.path.display()));
        }
        self.len += line.len() as u64;
        self.events.push(event);
        Ok(())
    }

    /// Keep an event whose write is stored but whose line could not be logged: its number
    /// is spent, and [`settle`](Self::settle) logs it before anything later.
    ///
    /// # Panics
    /// If `event.seq` is not [`next`](Self::next): a bug in this crate.
    pub fn owe(&mut self, event: Event) {
        assert_eq!(event.seq, self.next(), "a feed is gapless");
        self.owed.push(event);
    }

    /// Log every owed event, in order. Answers how many it logged; on an error the rest
    /// stay owed.
    pub fn settle(&mut self) -> Result<usize, String> {
        let mut logged = 0;
        while !self.owed.is_empty() {
            let event = self.owed[0].clone();
            self.write(event)?;
            self.owed.remove(0);
            logged += 1;
        }
        Ok(logged)
    }

    /// Seal the whole log again, every line to the current identity, when any line is
    /// plaintext or sealed only to an older identity ([`at_rest::Migration::Reseal`]): one
    /// file written whole and renamed over the old one, so it is the old log or the new.
    /// Answers whether it rewrote. Owed events stay owed.
    pub(crate) fn reseal(&mut self) -> Result<bool, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("read {}: {e}", self.path.display())),
        };
        if text.lines().all(|line| self.sealer.is_current_line(line)) {
            return Ok(false);
        }
        let mut sealed = String::new();
        for event in &self.events {
            sealed.push_str(&self.sealer.seal_line(&event.line())?);
            sealed.push('\n');
        }
        at_rest::replace(&self.path, sealed.as_bytes())?;
        self.len = sealed.len() as u64;
        Ok(true)
    }

    /// Every event, in order.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// The events after `after`, at most [`MAX_EVENTS`].
    pub fn after(&self, after: u64) -> &[Event] {
        let start = (after as usize).min(self.events.len());
        let end = (start + MAX_EVENTS).min(self.events.len());
        &self.events[start..end]
    }
}

/// The file in a state directory that names its feeds' EPOCH (ledger #4114): one line, the
/// epoch, minted the first time a host opens the directory and kept from then on.
pub const EPOCH_FILE: &str = "feed.epoch";

/// The longest epoch a reader may name; a minted one is 32 characters.
const MAX_EPOCH: usize = 64;

/// A feed's EPOCH is the door's name for its feed's incarnation (ledger #4114, the restored-door
/// case LF-5 of ledger #3559). A sequence number alone says where a follower is in A feed, not
/// in WHICH one: a door restored from a backup, or a host over a fresh state directory, numbers
/// its events from where its state says, and a follower whose cursor is at or below that head
/// would otherwise be answered events it never saw at numbers it already had, and miss the
/// events it is past. So the feed's JSON faces carry the epoch, a reader names it back with
/// `epoch=`, and a cursor from another epoch is refused as `Conflict`, as one past the head is.
///
/// One epoch for the whole host, every layer's feed (a backup copies the state directory as
/// one). It is not a secret, since every follower reads it, so the file is plaintext, `0600`
/// like every other state file. A restart keeps it. **A backup carries it too**, with every
/// other byte of state, so a restore names a new one ([`renew_epoch`], the binary's `epoch
/// <state dir> --renew`) before its host first opens.
///
/// Answers the epoch the directory names, minting and writing one when it names none.
pub(crate) fn load_or_mint_epoch(state_dir: &Path) -> Result<String, String> {
    match read_epoch(state_dir)? {
        Some(epoch) => Ok(epoch),
        None => renew_epoch(state_dir),
    }
}

/// The epoch `state_dir` names, or `None` when no host has opened it since the epoch was
/// introduced (the next open mints one). A file that names no epoch is refused, naming it.
pub fn read_epoch(state_dir: &Path) -> Result<Option<String>, String> {
    let path = state_dir.join(EPOCH_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let epoch = text.strip_suffix('\n').unwrap_or(&text);
            check_epoch(epoch).map_err(|why| format!("{}: {why}", path.display()))?;
            Ok(Some(epoch.to_string()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

/// Mint a new epoch for the state directory and write it whole, over the old one. The caller
/// holds the directory's lock. Answers the new epoch.
pub(crate) fn renew_epoch(state_dir: &Path) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("a feed epoch cannot be drawn: {e}"))?;
    let epoch: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    at_rest::replace(&state_dir.join(EPOCH_FILE), format!("{epoch}\n").as_bytes())?;
    Ok(epoch)
}

/// Whether `epoch` is one a feed could name: 1 to 64 lowercase letters, digits and hyphens.
///
/// ```
/// use ikigai_layers::feed::check_epoch;
///
/// assert!(check_epoch("5f0c9e3a1b2d4c6e8f0a1b2c3d4e5f60").is_ok());
/// assert!(check_epoch("").is_err());
/// assert!(check_epoch("a b").is_err());
/// ```
pub fn check_epoch(epoch: &str) -> Result<(), String> {
    let ok = !epoch.is_empty()
        && epoch.len() <= MAX_EPOCH
        && epoch
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "an epoch is 1 to {MAX_EPOCH} lowercase letters, digits and hyphens, as a feed's \
             JSON face names it"
        ))
    }
}

/// Make sure a feed file exists (so a layer's directory says it is a layer).
pub(crate) fn touch(path: &Path) -> Result<(), String> {
    at_rest::private_file()
        .create(true)
        .append(true)
        .open(path)
        .map(|_: File| ())
        .map_err(|e| format!("create {}: {e}", path.display()))
}

/// A cursor over several layers' feeds, `talk:12,tasks-bobby:40`: the last sequence number
/// the follower saw in each.
///
/// ```
/// use ikigai_layers::feed::{format_cursor, parse_cursor};
///
/// let cursor = parse_cursor("talk:12, tasks-bobby:40").unwrap();
/// assert_eq!(cursor["talk"], 12);
/// assert_eq!(format_cursor(&cursor), "talk:12,tasks-bobby:40");
/// assert!(parse_cursor("talk").is_err());
/// assert!(parse_cursor("talk:1,talk:2").is_err());
/// ```
pub fn parse_cursor(text: &str) -> Result<BTreeMap<String, u64>, String> {
    let mut cursor = BTreeMap::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (layer, seq) = part
            .rsplit_once(':')
            .ok_or_else(|| format!("`{part}` is not `layer:seq`"))?;
        let seq: u64 = seq
            .parse()
            .map_err(|_| format!("`{part}`: `{seq}` is not a sequence number"))?;
        if cursor.insert(layer.to_string(), seq).is_some() {
            return Err(format!("layer `{layer}` is named twice"));
        }
    }
    if cursor.is_empty() {
        return Err("names no layer (`layer:seq,…`)".into());
    }
    Ok(cursor)
}

/// The cursor's text form, in layer order.
pub fn format_cursor(cursor: &BTreeMap<String, u64>) -> String {
    cursor
        .iter()
        .map(|(layer, seq)| format!("{layer}:{seq}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The host's change signal: a generation every feed append bumps, and the wakers of every
/// read parked on it. One for the whole host, so one wait can cover any set of layers;
/// a woken reader re-checks its own layers, and a wake for another layer is a spurious
/// wake, which costs one check.
///
/// **A wait that ends leaves nothing behind**, whichever way it ends: a [`Changed`] takes its
/// waker back out when it is dropped, so a long poll that times out on a quiet layer does
/// not stay parked until the next write. Before that, every timed-out wait left its waker
/// (and so its task) here until some write on the host woke it, and a participant holding
/// any feed grant could grow the host's memory by repeating short waits (the audit of
/// 2026-10-11).
#[derive(Default)]
pub struct Notify {
    state: Mutex<Parked>,
    /// A test's pause, run after every bump (see [`pause_after_bump`](Self::pause_after_bump)).
    paused: Mutex<Option<AfterBump>>,
}

/// What a test runs after every bump, on the thread that bumped.
type AfterBump = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The generation and the parked readers, each under the id its [`Changed`] holds.
#[derive(Default)]
struct Parked {
    generation: u64,
    next_id: u64,
    wakers: Vec<(u64, Waker)>,
}

impl Notify {
    /// The current generation.
    pub fn generation(&self) -> u64 {
        self.state.lock().expect("notify lock").generation
    }

    /// Bump the generation and wake every parked reader.
    pub fn bump(&self) {
        let wakers = {
            let mut state = self.state.lock().expect("notify lock");
            state.generation += 1;
            std::mem::take(&mut state.wakers)
        };
        for (_, waker) in wakers {
            waker.wake();
        }
        let paused = self.paused.lock().expect("pause lock").clone();
        if let Some(pause) = paused {
            pause();
        }
    }

    /// **For tests only** (ledger #5495): run `pause` on the bumping thread after every bump,
    /// once the readers are woken, or nothing with `None`. A write bumps before it returns, so
    /// a test that holds it here holds the write between its announcement and the kernel's
    /// own cut after it, and can show that a read issued there already sees what the feed
    /// announced. No deployment calls it.
    #[doc(hidden)]
    pub fn pause_after_bump(&self, pause: Option<AfterBump>) {
        *self.paused.lock().expect("pause lock") = pause;
    }

    /// A future that is ready once the generation differs from `seen`.
    pub fn changed(&self, seen: u64) -> Changed<'_> {
        Changed {
            notify: self,
            seen,
            id: None,
        }
    }

    /// How many waits are parked on the signal now. A wait is parked only while it waits:
    /// it leaves when an event wakes it, when its own timeout ends it, or when its read is
    /// dropped.
    pub fn parked(&self) -> usize {
        self.state.lock().expect("notify lock").wakers.len()
    }
}

/// See [`Notify::changed`].
pub struct Changed<'a> {
    notify: &'a Notify,
    seen: u64,
    /// The id this wait's waker is parked under, once it has parked.
    id: Option<u64>,
}

impl std::future::Future for Changed<'_> {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = &mut *self;
        let mut state = this.notify.state.lock().expect("notify lock");
        if state.generation != this.seen {
            // A bump took every waker, this one included; anything still parked under this
            // id is removed on drop.
            return Poll::Ready(());
        }
        let parked = this
            .id
            .and_then(|id| state.wakers.iter_mut().find(|(at, _)| *at == id));
        match parked {
            Some((_, waker)) => {
                if !waker.will_wake(cx.waker()) {
                    *waker = cx.waker().clone();
                }
            }
            None => {
                let id = state.next_id;
                state.next_id += 1;
                state.wakers.push((id, cx.waker().clone()));
                this.id = Some(id);
            }
        }
        Poll::Pending
    }
}

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            // Never a second panic while unwinding: a poisoned lock still holds the list.
            let mut state = self
                .notify
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.wakers.retain(|(at, _)| *at != id);
        }
    }
}

/// Park until `ready()` says yes or `wait` has passed, whichever is first. `ready` is
/// checked first, so a zero wait is a plain read.
pub async fn wait_until(notify: &Notify, wait: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + wait;
    loop {
        // Read the generation BEFORE checking, so an append between the check and the
        // park is seen as a change rather than slept through.
        let seen = notify.generation();
        if ready() {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let changed = notify.changed(seen);
        let timer = futures_timer::Delay::new(deadline - now);
        futures::pin_mut!(changed);
        futures::future::select(changed, timer).await;
    }
}
