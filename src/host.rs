//! The host: the configuration it was opened with, and each layer's state.

use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::at_rest::{self, KeyCheck, Migration, Sealer, StateKey};
use crate::channel::Channel;
use crate::config::{self, Config, ConfigError, LayerDef, Model, Participants};
use crate::feed::{self, Event, FeedLog, Notify};
use crate::feeds::FeedShare;
use crate::json::{egress_context, Egress};
use crate::onboard::apply::{LobbyRate, Onboard};
use crate::onboard::join::{self, Join};
use crate::tuplespace::{Lease, LeaseState, Tuplespace};
use ikigai_store::budget::EvaluationBudget;

/// One layer's state.
pub struct LayerState {
    /// Its definition, fixed for the life of the host.
    pub def: LayerDef,
    /// Serializes the layer's writes, ACROSS the admission sub-request (an await), so a
    /// sequence number is assigned, validated, stored and logged as one step.
    pub(crate) write: futures::lock::Mutex<()>,
    /// Its feed.
    pub(crate) feed: Mutex<FeedLog>,
    /// The model's state.
    pub(crate) model: ModelState,
    /// The context its JSON-LD faces compact with: its egress context with the host's stamp
    /// terms merged in ([`crate::json::egress_context`]), checked when the host opened.
    pub(crate) egress: serde_json::Value,
}

/// The state each access model holds. One arm per built model; the `graph` model
/// (ledger #1170, arc 14) would be the next.
// One per layer, held behind the layer's `Arc` for the host's life: the arms' sizes (the
// tuplespace's grew with its sealer and budget) cost nothing worth a box.
#[allow(clippy::large_enum_variant)]
pub enum ModelState {
    /// A channel's entries.
    Channel(RwLock<Channel>),
    /// A tuplespace's space, receipts and index.
    Tuplespace(Tuplespace),
}

impl LayerState {
    /// The channel, for a channel layer.
    ///
    /// # Panics
    /// On a layer of another model: a channel's actions are bound only on channel layers,
    /// so this is a bug in this crate, never a caller's input.
    pub(crate) fn channel(&self) -> &RwLock<Channel> {
        match &self.model {
            ModelState::Channel(channel) => channel,
            _ => unreachable!("channel actions are bound only on channel layers"),
        }
    }

    /// The tuplespace, for a tuplespace layer.
    ///
    /// # Panics
    /// On a layer of another model, as [`channel`](Self::channel).
    pub(crate) fn tuplespace(&self) -> &Tuplespace {
        match &self.model {
            ModelState::Tuplespace(space) => space,
            _ => unreachable!("tuplespace actions are bound only on tuplespace layers"),
        }
    }

    /// Record, under the layer's write lock, everything due on this layer by `now`: each lease
    /// lapse and each retention batch, interleaved in the order they fell due ([`Self::record_lapses`]).
    /// The host's sweep, at open and as a deployment schedules it, for leases and retention
    /// alike (ledger #4082). Answers whether anything changed.
    pub(crate) async fn sweep(&self, now: ikigai_core::Time) -> Result<bool, String> {
        let ModelState::Tuplespace(space) = &self.model else {
            return Ok(false);
        };
        let time = crate::time::xsd_date_time(now);
        if self.def.retain.is_none()
            && space
                .index
                .read()
                .expect("tuplespace lock")
                .due(&time)
                .is_empty()
        {
            return Ok(false);
        }
        let _write = self.write.lock().await;
        self.record_lapses(now).await
    }

    /// Record every lapse due by `now`, and every receipt retention has expired by then, for a
    /// caller that ALREADY holds the layer's write lock: the sweep ([`Self::sweep`]) and every
    /// write on the layer (`out`, `take`, a settle), first thing, with the instant it stamps its
    /// own event with. A read records nothing: it computes the same lapses and expiries
    /// (ledgers #4075, #4082).
    ///
    /// Each is recorded at the instant it fell due, not the instant someone noticed: a lapse at
    /// its lease's `until` ([`Self::record_lapse`]), a retention batch at the instant its last
    /// receipt expired ([`Self::record_retention`]). They are recorded in that order, each
    /// lapse after the retention due by its `until`, so every event lands no later than `now`
    /// and the feed's times never go backward (ledger #4076). The lock is what keeps a write
    /// and the sweep from both recording one: whichever runs second finds nothing due.
    /// Answers whether anything changed.
    pub(crate) async fn record_lapses(&self, now: ikigai_core::Time) -> Result<bool, String> {
        let ModelState::Tuplespace(space) = &self.model else {
            return Ok(false);
        };
        if self.def.retain.is_some() {
            // Finish a batch whose `sweep` is logged but whose deletion was interrupted.
            let feed = self.feed.lock().expect("feed lock");
            if let Some(event) = feed.events().iter().rev().find(|e| e.sweep.is_some()) {
                space.expire(
                    &event.sweep.as_ref().expect("sweep event").before,
                    event.seq,
                )?;
            }
        }
        let time = crate::time::xsd_date_time(now);
        let due = space.index.read().expect("tuplespace lock").due(&time);
        let mut changed = false;
        for receipt in due {
            let until = receipt
                .lease
                .as_ref()
                .map_or(0, |l| crate::tuplespace::until_millis(&l.until));
            self.record_retention(space, ikigai_core::Time::from_millis(until))?;
            self.record_lapse(space, receipt).await?;
            changed = true;
        }
        changed |= self.record_retention(space, now)?;
        Ok(changed)
    }

    /// Record one lapse: the lease file first, with the number of its `returned` event, then
    /// the tuple back in the space, then the event, at the lease's `until` (ledger #4075). A
    /// lapse already stored whose tuple could not be dropped back only drops it back.
    async fn record_lapse(
        &self,
        space: &Tuplespace,
        mut receipt: crate::tuplespace::Receipt,
    ) -> Result<(), String> {
        if let Some(lease) = receipt
            .lease
            .clone()
            .filter(|l| l.state == LeaseState::Held)
        {
            let seq = {
                let mut feed = self.feed.lock().expect("feed lock");
                feed.settle()?;
                feed.next()
            };
            let lapsed = Lease {
                state: LeaseState::Lapsed {
                    seq,
                    time: lease.until.clone(),
                },
                until: lease.until,
            };
            space.store.write_lease(&receipt.id, &lapsed)?;
            space.record_lease(&receipt.id, lapsed.clone());
            receipt.lease = Some(lapsed);
            let event = crate::tuplespace::returned_event(&receipt).expect("a lapse");
            // Stored, so its number is spent: owed when the feed cannot take it now.
            let mut feed = self.feed.lock().expect("feed lock");
            let _ = feed.append(event.clone()).inspect_err(|_| feed.owe(event));
        }
        space.return_tuple(&self.def.name, &receipt).await
    }

    /// Record the receipts retention has expired by `due` as one `sweep` batch, by
    /// `urn:layers:retention`, then delete them. Logging the aggregate first commits the
    /// batch; replay finishes any interrupted deletion before another batch.
    ///
    /// The event's time is the instant the batch's last receipt expired (its take, plus the
    /// window, plus one millisecond, since a receipt expires once its take is strictly before
    /// `now - retain`), never the instant the host noticed, and never before the feed's last
    /// event (a receipt out of play only since that event, a take of its tuple again, expired
    /// then). Its `before` is that instant less the window, so the event reads exactly as a
    /// sweep run at its own time would have (ledger #4082).
    fn record_retention(&self, space: &Tuplespace, due: ikigai_core::Time) -> Result<bool, String> {
        let Some(retain) = self.def.retain else {
            return Ok(false);
        };
        let window = u64::try_from(retain.as_millis()).unwrap_or(u64::MAX);
        let Some(cutoff) = due.as_millis().checked_sub(window) else {
            return Ok(false);
        };
        let mut feed = self.feed.lock().expect("feed lock");
        feed.settle()?;
        let seq = feed.next();
        let cutoff_at = crate::time::xsd_date_time(ikigai_core::Time::from_millis(cutoff));
        let Some(latest) = space.latest_expired(&cutoff_at, seq)? else {
            return Ok(false);
        };
        let last = feed
            .events()
            .last()
            .map_or(0, |e| crate::tuplespace::until_millis(&e.time));
        let at = latest.saturating_add(window).saturating_add(1).max(last);
        // Never past the cutoff `due` gives, even when an earlier event's time was later.
        let before = crate::time::xsd_date_time(ikigai_core::Time::from_millis(
            at.saturating_sub(window).min(cutoff),
        ));
        let count = space.expired(&before, seq)?.len() as u64;
        if count == 0 {
            return Ok(false);
        }
        feed.append(Event {
            seq,
            time: crate::time::xsd_date_time(ikigai_core::Time::from_millis(at)),
            kind: "sweep".into(),
            iri: crate::name::layer_iri(&self.def.name),
            by: "urn:layers:retention".into(),
            sweep: Some(feed::Sweep {
                count,
                before: before.clone(),
            }),
        })?;
        space.expire(&before, seq)?;
        Ok(true)
    }

    /// The feed's events after `after`, at most [`feed::MAX_EVENTS`].
    pub fn events_after(&self, after: u64) -> Vec<Event> {
        self.feed.lock().expect("feed lock").after(after).to_vec()
    }

    /// The last sequence number in the feed.
    pub fn last_seq(&self) -> u64 {
        self.feed.lock().expect("feed lock").last()
    }
}

/// The file in a state directory that its one host holds locked: [`Host::open`] takes it,
/// and the host's drop (or its process's exit, however it ends) releases it. It holds the
/// holder's process id, for the refusal a second opener reads.
pub const LOCK_FILE: &str = "host.lock";

/// A layer host: what [`crate::space`] binds.
///
/// Opened over two directories: the CONFIG directory (definitions, shapes, contexts,
/// participants, manifests: the operator's, read-only here) and the STATE directory (each
/// layer's entries and feed, `<state>/{layer}/`, written only by this host). **One host per
/// state directory**: the write lock that keeps a feed gapless is in-process, so the host
/// holds [`LOCK_FILE`] in the state directory exclusively for as long as it lives, and a
/// second host (another door, or another `Host::open` in the same process) is refused
/// naming the holder's pid (ledger #1267).
///
/// **State is sealed at rest** ([`crate::at_rest`], ledger #2011): every file the host writes
/// under `<state>/{layer}/` is age ciphertext sealed to the host's key, a [`StateKey`] read
/// from an identity file whose PATH the deployment hands over (config home and flags, never
/// an environment variable). Files are created `0600` and directories `0700`, and an open makes
/// every file and directory already there the same.
///
/// Definitions are read once, at open, because each layer binds its own endpoints; adding
/// or changing a layer means opening the host again. Participants and manifests are read
/// on every use, because the door's enrollment is live (cli re-reads `clients.json` per
/// connection) and a participant enrolled a minute ago must be able to write.
pub struct Host {
    config_dir: PathBuf,
    pub(crate) configuration: tokio::sync::Mutex<crate::change::Snapshot>,
    layers: BTreeMap<String, Arc<LayerState>>,
    pub(crate) committed_layers: std::sync::RwLock<BTreeMap<String, LayerDef>>,
    notify: Arc<Notify>,
    /// The feeds' epoch, the incarnation of this state (ledger #4114, [`feed::EPOCH_FILE`]).
    epoch: String,
    /// The ONE time budget every tuplespace layer's `match=` runs within (ledger #1362).
    match_budget: EvaluationBudget,
    /// The byte budget of every entries answer (ledger #4749, [`config::load_entries_budget`]).
    entries_budget: Option<usize>,
    /// The host's own JSON-LD processor, bound into no space (ledger #1371).
    json: Egress,
    /// Every feed layer's one shared copy, in a kernel of the host's own (ledger #3284).
    feeds: FeedShare,
    /// Onboarding (ledger #2009): the `[onboard]` table, when `layers.toml` has one.
    onboard: Option<Onboard>,
    /// The public join (ledger #3290), when a layer says `join = "public"`.
    join: Option<Join>,
    /// Every lobby's rate of says.
    lobby_rate: LobbyRate,
    /// The one write at a time ([`Host::turn`]).
    turn: tokio::sync::Mutex<()>,
    /// Held, never read: the state directory's lock lives exactly as long as the host.
    _lock: File,
}

pub(crate) struct Checked {
    match_budget: EvaluationBudget,
    entries_budget: Option<usize>,
    onboard: Option<Onboard>,
    join_config: Option<(config::JoinConfig, ikigai_core::Kernel)>,
    json: Egress,
    egress: BTreeMap<String, serde_json::Value>,
}

// Both open and a staged change run these checks before touching state. Host options
// are read-only at runtime. Resolve their key references at home, never in the journal.
pub(crate) async fn check_config(config: &Config, home: &Path) -> Result<Checked, ConfigError> {
    let match_budget = EvaluationBudget::new(config::load_match_budget(&config.dir)?);
    let entries_budget = config::load_entries_budget(&config.dir, &config.layers)?;
    let onboard = config::load_onboard(home, &config.layers)?;
    if let Some(onboard) = &onboard {
        config::check_controller_says(onboard, &config.collabs)?;
    }
    let onboard = onboard.map(Onboard::new);
    let join_config = if let Some(join) = config::load_join(home, &config.layers)? {
        let signer = Join::checked_signer(&join)
            .await
            .map_err(|e| ConfigError(format!("`join.host_key` cannot sign an entitlement: {e}")))?;
        Some((join, signer))
    } else {
        None
    };
    let json = Egress::new();
    let mut egress = BTreeMap::new();
    for (name, def) in &config.layers {
        compile_shapes(def).map_err(|e| ConfigError(format!("layer `{name}`: {e}")))?;
        let context = egress_context(&def.context)
            .map_err(|e| ConfigError(format!("layer `{name}`: {e}")))?;
        json.check_async(name, &context)
            .await
            .map_err(|e| ConfigError(format!("layer `{name}`: {e}")))?;
        egress.insert(name.clone(), context);
    }
    Ok(Checked {
        match_budget,
        entries_budget,
        onboard,
        join_config,
        json,
        egress,
    })
}

impl Host {
    /// Open a host whose state is sealed with `key`: [`open_with`](Self::open_with) and
    /// [`Migration::None`], so a state directory holding any plaintext file is refused, naming
    /// it and the migration option.
    pub fn open(
        config_dir: impl AsRef<Path>,
        state_dir: impl AsRef<Path>,
        key: &StateKey,
    ) -> Result<Arc<Host>, ConfigError> {
        Self::open_with(config_dir, state_dir, key, Migration::None)
    }

    /// Open a host: check the whole configuration (a manifest that breaks the isolation
    /// rule stops the host here, not at its first read, and so do shapes the validator cannot
    /// compile, and so does an egress context that cannot carry the host's stamps to its JSON-LD
    /// faces, see [`Egress::check`]), take the state directory's lock (refused, naming the
    /// holder's pid, when another host holds it), make its files `0600` and directories
    /// `0700`, check `key` against the directory's [`at_rest::KEY_CHECK`] (a key that does
    /// not open it is refused before anything else is read), then open every layer's state,
    /// repairing a feed that lost the event of an entry stored just before a crash.
    ///
    /// With [`Migration::None`] a layer directory holding any plaintext file refuses the
    /// open, naming the file. With [`Migration::Reseal`] each layer is first opened accepting
    /// plaintext, everything in it not sealed to the current identity is sealed again in
    /// place, and it is then opened as [`Migration::None`] would open it, so the open fails if
    /// anything was left behind.
    ///
    /// Only the layers the configuration defines are the host's state: a directory under the
    /// state directory that no definition names is neither read nor sealed.
    pub fn open_with(
        config_dir: impl AsRef<Path>,
        state_dir: impl AsRef<Path>,
        key: &StateKey,
        migration: Migration,
    ) -> Result<Arc<Host>, ConfigError> {
        let home = config_dir.as_ref();
        let config_lock = if home.exists() {
            loop {
                let shared = crate::change::lock_shared(home)?;
                if !home.join(".change").exists() && !home.join(".change").is_symlink() {
                    break Some(shared);
                }
                drop(shared);
                let exclusive = crate::change::lock(home)?;
                crate::change::recover(home)?;
                drop(exclusive);
            }
        } else {
            None
        };
        let configuration = tokio::sync::Mutex::new(crate::change::Snapshot::read(home)?);
        let config = Config::load(home)?;
        let Checked {
            match_budget,
            entries_budget,
            onboard,
            join_config,
            json,
            mut egress,
        } = futures::executor::block_on(check_config(&config, home))?;
        drop(config_lock);
        let public: std::collections::BTreeSet<String> = config
            .layers
            .values()
            .filter(|d| d.feed.as_ref().is_some_and(|f| f.public))
            .map(|d| d.name.clone())
            .collect();
        let state_dir = state_dir.as_ref();
        let lock = lock_state(state_dir).map_err(ConfigError)?;
        at_rest::tighten(state_dir).map_err(ConfigError)?;
        let check = KeyCheck::verify(state_dir, key).map_err(ConfigError)?;
        // Write hybrid, read everything (ledger #4713): a key whose current identity is X25519
        // is upgraded by the migration and refused without it, before anything is written.
        let upgraded;
        // A key that already begins with a hybrid identity: an earlier run did step one, or
        // the operator did it by hand (a first upgrade, or one after going back), so it tells
        // a stopped run from a new upgrade only with what the state says (ledger #5508).
        let resuming = key.is_post_quantum();
        let key = match migration {
            Migration::Reseal => {
                upgraded = key.upgrade().map_err(ConfigError)?;
                &upgraded
            }
            Migration::None => match key.refuse_classical() {
                Some(why) => return Err(ConfigError(why)),
                None => key,
            },
        };
        if migration == Migration::None {
            refuse_plaintext(state_dir, config.layers.keys()).map_err(ConfigError)?;
        } else {
            let mut files = vec![
                state_dir.join(at_rest::KEY_CHECK),
                state_dir.join(crate::onboard::join::LIMITS_FILE),
            ];
            for name in config.layers.keys() {
                files.extend(layer_files(&state_dir.join(name)).map_err(ConfigError)?);
            }
            at_rest::backup_state(state_dir, &files, resuming).map_err(ConfigError)?;
        }
        let mut resealed = 0;
        let epoch = feed::load_or_mint_epoch(state_dir)
            .map_err(|e| ConfigError(format!("the feed epoch: {e}")))?;
        let sealer = Sealer::new(key);
        let opened_at = ikigai_core::Time::from_millis(system_millis());
        let join = join_config
            .map(|join| {
                Join::load(
                    join,
                    public,
                    &config.dir,
                    state_dir,
                    &sealer,
                    migration == Migration::Reseal,
                    opened_at,
                )
                .map_err(|e| ConfigError(format!("the public join: {e}")))
            })
            .transpose()?;
        let committed_layers = std::sync::RwLock::new(config.layers.clone());
        let mut layers = BTreeMap::new();
        for (name, def) in config.layers {
            let dir = state_dir.join(&name);
            let context = egress.remove(&name).expect("checked above");
            if migration == Migration::Reseal {
                // A CLONE: every layer shares the one overdue count (ledger #1362).
                open_layer(
                    def.clone(),
                    &dir,
                    match_budget.clone(),
                    context.clone(),
                    &Sealer::migrating(key),
                )
                .and_then(|state| reseal_layer(&state))
                .map(|n| resealed += n)
                .map_err(|e| ConfigError(format!("layer `{name}` state, sealing it: {e}")))?;
            }
            let state = open_layer(def, &dir, match_budget.clone(), context, &sealer)
                .map_err(|e| ConfigError(format!("layer `{name}` state: {e}")))?;
            layers.insert(name, Arc::new(state));
        }
        check
            .settle(key, migration == Migration::Reseal)
            .map_err(ConfigError)?;
        if migration == Migration::Reseal {
            // Every file is sealed again: the next upgrade, after going back, copies again.
            at_rest::finish_reseal(state_dir).map_err(ConfigError)?;
        }
        if resealed > 0 {
            let files = if resealed == 1 { "file" } else { "files" };
            eprintln!(
                "ikigai-layers: sealed {resealed} layer state {files} in {} again to the \
                 current identity, the first in {}; an identity after it can be removed once \
                 you no longer need the copies the upgrade kept",
                state_dir.display(),
                key.path().display()
            );
        }
        at_rest::remind_leftovers(state_dir, key);
        let host = Arc::new_cyclic(|weak| {
            let feeds = FeedShare::new(weak.clone(), &layers);
            Host {
                config_dir: config.dir,
                configuration,
                layers,
                committed_layers,
                notify: Arc::new(Notify::default()),
                epoch,
                match_budget,
                entries_budget,
                json,
                feeds,
                onboard,
                join,
                lobby_rate: LobbyRate::default(),
                turn: tokio::sync::Mutex::new(()),
                _lock: lock,
            }
        });
        // Catch up on the grants layer: an entitlement said while no host ran is applied now,
        // and one already applied changes nothing (ledger #2009).
        futures::executor::block_on(host.apply_entitlements(opened_at));
        // A restart records what lapsed and what retention expired while no host ran, each at
        // the instant it fell due, in that order (ledgers #4077, #4082).
        futures::executor::block_on(host.sweep_leases(opened_at))?;
        Ok(host)
    }

    /// Record every receipt each layer's retention window has expired by `now`, as one
    /// `sweep` per batch at the instant its last receipt expired (ledger #4082). Called at
    /// open and before every write on a layer with `retain`, never before a read (a read
    /// computes the expiry and does not show those receipts). A deployment schedules this
    /// method too, from [`next_expiry`](Self::next_expiry), so the `sweep` reaches the feed
    /// without waiting for the next write.
    ///
    /// The same sweep as [`sweep_leases`](Self::sweep_leases): on a layer that also leases,
    /// it records the lapses due too, in time order with the batches, so the feed's times never
    /// go backward whichever the deployment calls.
    pub async fn sweep_retention(&self, now: ikigai_core::Time) -> Result<(), ConfigError> {
        self.sweep(now, "retention").await
    }

    /// Return to the space every tuple whose lease has lapsed by `now` (ledger #2119), each
    /// recorded at its lease's `until`. Called at open and before every write on a layer, never
    /// before a read (ledger #4075); a deployment schedules this method too, from
    /// [`next_lapse`](Self::next_lapse), so a lapsed tuple's `returned` event reaches the feed
    /// without waiting for the next write.
    ///
    /// The same sweep as [`sweep_retention`](Self::sweep_retention): on a layer that also
    /// retains, it records the retention batches due too, in time order with the lapses.
    pub async fn sweep_leases(&self, now: ikigai_core::Time) -> Result<(), ConfigError> {
        self.sweep(now, "leases").await
    }

    async fn sweep(&self, now: ikigai_core::Time, what: &str) -> Result<(), ConfigError> {
        for (name, state) in &self.layers {
            if state
                .sweep(now)
                .await
                .map_err(|e| ConfigError(format!("layer `{name}` {what}: {e}")))?
            {
                self.notify.bump();
            }
        }
        Ok(())
    }

    /// When retention next expires a receipt: across every layer with `retain`, the earliest
    /// instant a receipt out of play passes its window, or `None` when none can (ledger #4082).
    /// A deployment schedules it as it does [`next_lapse`](Self::next_lapse), and the loop
    /// there waits for whichever comes first. A write can make an earlier one (a take of a
    /// tuple pending again frees its old receipt); it appends to the feed, which bumps
    /// [`notify`](Self::notify). Each answer scans the layer's receipts.
    pub fn next_expiry(&self) -> Option<ikigai_core::Time> {
        self.layers
            .values()
            .filter_map(|state| match (&state.model, state.def.retain) {
                (ModelState::Tuplespace(space), Some(retain)) => space
                    .index
                    .read()
                    .expect("tuplespace lock")
                    .next_expiry(retain),
                _ => None,
            })
            .min()
    }

    /// When the next lease lapse is due: the earliest `until` of a held lease across every
    /// layer, or `None` when no lease is held (ledger #4077). Each tuplespace layer keeps its
    /// held leases ordered by `until` beside its live receipts, so this is one lookup per
    /// layer, never a scan of receipts. An instant at or before now means a lapse is due
    /// already (a lease that lapsed and is not recorded yet stays held until it is).
    ///
    /// The library owns no timer (wasm32 has none, [`crate::timer`]), so the DEPLOYMENT
    /// schedules the sweep: it sleeps until this instant with its own timer, calls
    /// [`sweep_leases`](Self::sweep_leases), and asks again. A take or a renew can make an
    /// earlier `until` than the one it is sleeping toward; both bump [`notify`](Self::notify),
    /// so the loop wakes on that signal too and asks again. The signal is a hint, bumped by
    /// every feed append and every settle besides: a wake that finds nothing earlier simply
    /// sleeps again. Under the computed lapse (ledger #4075) a late or missed wake only
    /// delays when the feed shows `returned`, never what a reader or a taker sees. Retention is
    /// scheduled the same way, from [`next_expiry`](Self::next_expiry) (ledger #4082), so the
    /// loop below waits for whichever is first.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::time::Duration;
    /// use ikigai_core::Clock;
    /// use ikigai_layers::{timer::Timer, ConfigError, Host};
    ///
    /// /// A deployment's lease loop: the host's clock and the deployment's own timer.
    /// async fn sweep_loop(
    ///     host: Arc<Host>,
    ///     clock: Arc<dyn Clock>,
    ///     timer: Arc<dyn Timer>,
    /// ) -> Result<(), ConfigError> {
    ///     loop {
    ///         host.sweep_leases(clock.now()).await?;
    ///         // Read the signal BEFORE asking, so a take between the two wakes the wait.
    ///         let seen = host.notify().generation();
    ///         let woken = host.notify().changed(seen);
    ///         let next = [host.next_lapse(), host.next_expiry()].into_iter().flatten().min();
    ///         match next {
    ///             Some(due) => {
    ///                 let delay = due.as_millis().saturating_sub(clock.now().as_millis());
    ///                 let slept = timer.sleep(Duration::from_millis(delay));
    ///                 futures::pin_mut!(woken, slept);
    ///                 futures::future::select(woken, slept).await;
    ///             }
    ///             None => woken.await,
    ///         }
    ///     }
    /// }
    /// # let _ = sweep_loop;
    /// ```
    pub fn next_lapse(&self) -> Option<ikigai_core::Time> {
        self.layers
            .values()
            .filter_map(|state| match &state.model {
                ModelState::Tuplespace(space) => {
                    space.index.read().expect("tuplespace lock").next_lapse()
                }
                ModelState::Channel(_) => None,
            })
            .min()
    }

    /// The feeds' epoch: this host's name for the incarnation of its state, which every feed's
    /// JSON face carries and a reader's `epoch=` is checked against (ledger #4114). Minted the
    /// first time a host opens its state directory, and kept across restarts.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Name a new feed epoch for `state_dir`, as the step a RESTORE takes before its host first
    /// opens (ledger #4114): a backup carries the epoch with the rest of the state, so without
    /// this a follower whose cursor came from after the backup cannot be told that the restored
    /// feed numbers those events again. Every follower then resynchronizes from 0, which an
    /// at-least-once follower already handles. Answers the new epoch.
    ///
    /// # Errors
    ///
    /// When a host holds the directory (an epoch changes only while no host reads it, naming
    /// the holder's pid as [`Host::open`] does), or when the epoch cannot be drawn or written.
    pub fn renew_epoch(state_dir: impl AsRef<Path>) -> Result<String, ConfigError> {
        let state_dir = state_dir.as_ref();
        if !state_dir.join(at_rest::KEY_CHECK).is_file() {
            return Err(ConfigError(format!(
                "{} is not a state directory a layer host has opened (it holds no {}), so it \
                 has no feed epoch to renew",
                state_dir.display(),
                at_rest::KEY_CHECK
            )));
        }
        let _lock = lock_state(state_dir).map_err(ConfigError)?;
        feed::renew_epoch(state_dir).map_err(|e| ConfigError(format!("the feed epoch: {e}")))
    }

    /// The configuration directory the host was opened over: where its door's enrollment
    /// lives, and where applying an entitlement writes.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// The lobbies (`lobby = true` channels), by name.
    pub fn lobbies(&self) -> Vec<&str> {
        self.layers
            .iter()
            .filter(|(_, s)| s.def.lobby)
            .map(|(n, _)| n.as_str())
            .collect()
    }

    /// The capability a door mints for a certificate its enrollment does not name, on this
    /// host: `say` on every lobby and nothing else, under
    /// [`crate::onboard::lobby_principal`] (`host` is the door's instance name). `Ok(None)`
    /// when the host has no lobby: the door then refuses the certificate, as it always did.
    ///
    /// With ikigai-cli at or after the release carrying
    /// [f1d2124](https://github.com/ikigai-rs/ikigai-cli/commit/f1d2124b6eff40512aed346fd2a8ffa3ef917771),
    /// a QUIC door with a lobby admits an unlisted, in-window client certificate and mints
    /// this capability: `say` on the lobbies only. A door without a lobby still refuses it.
    /// Set `[onboard]`'s `trust_dir` to the door's `<quic cert dir>/clients`, so an applied
    /// entitlement installs the certificate where the door reads it. Start the door with a
    /// short instance name, e.g. `--name lobby`, for the lobby principal (ledger #2009).
    ///
    /// A joined identity, a denied certificate and the rest of [`door_capability`] apply here
    /// too, with no source address and the system clock.
    ///
    /// [`door_capability`]: Self::door_capability
    pub fn lobby_capability(
        &self,
        host: &str,
        fingerprint: &str,
    ) -> Result<Option<ikigai_core::Capability>, String> {
        self.door_capability(
            host,
            fingerprint,
            None,
            ikigai_core::Time::from_millis(system_millis()),
        )
    }

    /// The capability a door mints at a connection for a certificate its own enrollment does
    /// not name (ledger #3290): nothing (`Ok(None)`) for a fingerprint on the deny list or on
    /// a host with no lobby; `read` and `feed` on its public layers for a live joined
    /// identity, and it can do nothing else; `say` on every lobby otherwise. An identity past
    /// its idle limit lapses here, its certificate leaves the trust set, and it is a stranger
    /// again.
    ///
    /// `source` is the connection's address, where the door knows it, with or without a port.
    /// The per-address join limit counts its IPv4 address or its IPv6 network (`join.ipv6_prefix`
    /// bits, a /64 by default), by a keyed hash and never as the address itself; `now` decides
    /// expiry and when that hash's key is replaced.
    pub fn door_capability(
        &self,
        host: &str,
        fingerprint: &str,
        source: Option<&str>,
        now: ikigai_core::Time,
    ) -> Result<Option<ikigai_core::Capability>, String> {
        let fp = crate::name::fold_fingerprint(fingerprint).ok_or_else(|| {
            format!("`{fingerprint}` is not a SHA-256 fingerprint (64 hex digits)")
        })?;
        let (denied, problem) = join::read_deny(&self.config_dir);
        if denied.contains(&fp) {
            return Ok(None);
        }
        if let Some(problem) = problem {
            return Err(problem);
        }
        if let Some(join) = &self.join {
            if let Some(capability) = join.connect(&fp, source, now)? {
                return Ok(Some(capability));
            }
        }
        let lobbies = self.lobbies();
        if lobbies.is_empty() {
            return Ok(None);
        }
        let principal = crate::onboard::lobby_principal(host, fingerprint)?;
        ikigai_core::Capability::scoped(
            lobbies
                .iter()
                .map(|layer| crate::name::layer_cap("say", layer)),
        )
        .with_principal(&principal)
        .map(Some)
        .map_err(|e| format!("{principal}: {e}"))
    }

    /// The onboarding status ([`crate::onboard::STATUS`]), when the host has `[onboard]`.
    pub fn onboard_status(&self) -> Option<crate::onboard::Status> {
        self.onboard.as_ref().map(Onboard::status)
    }

    /// The onboarding configuration, when the host has one.
    pub fn onboard_config(&self) -> Option<&config::OnboardConfig> {
        self.onboard.as_ref().map(|o| &o.config)
    }

    /// Apply the grants layer's entitlements, at `now`. Nothing to do without `[onboard]`.
    pub(crate) async fn apply_entitlements(&self, now: ikigai_core::Time) {
        if let Some(onboard) = &self.onboard {
            let mut snapshot = self.configuration.lock().await;
            let _lock = match crate::change::lock_for_write(self.config_dir()) {
                Ok(lock) => lock,
                Err(e) => {
                    eprintln!("ikigai-layers: onboard: applying entitlements failed: {e}");
                    onboard.failed(e.to_string());
                    return;
                }
            };
            let current = snapshot.check(self.config_dir()).is_ok();
            onboard.apply(self, now).await;
            // Do not adopt unrelated hand edits as the baseline for a runtime write.
            if current {
                if let Ok(next) = crate::change::Snapshot::read(self.config_dir()) {
                    *snapshot = next;
                }
            }
        }
    }

    /// The public join, when the host has one.
    pub(crate) fn join(&self) -> Option<&Join> {
        self.join.as_ref()
    }

    /// The check on every request a certificate's own name makes: a denied fingerprint is
    /// refused, and a joined identity's read is recorded or its lapse refused. Other
    /// principals pass, so a participant named some other way is not read from disk here.
    /// `now` is read only when the join judges a joined identity, so a request by anyone else
    /// reads no clock (ledger #4689).
    ///
    /// `Ok(true)` when it judged the principal (a certificate's own name): the caller's answer
    /// must then not be cached, or a cache hit would skip this check (ledger #4697).
    pub(crate) fn gate(
        &self,
        principal: &str,
        now: impl FnOnce() -> Option<ikigai_core::Time>,
    ) -> ikigai_core::Result<bool> {
        let Some(fp) = crate::name::Participant::parse(principal)
            .ok()
            .and_then(|p| p.fingerprint().map(str::to_string))
        else {
            return Ok(false);
        };
        if join::read_deny(&self.config_dir).0.contains(&fp) {
            return Err(join::denied(&fp));
        }
        if let Some(join) = &self.join {
            join.gate(&fp, principal, now)?;
        }
        Ok(true)
    }

    /// This host's one write at a time, held by `say` and `out` on any layer from before their
    /// content is parsed until the entry is stored and what was parsed is dropped: so what
    /// writes hold in memory together is what one may hold, however many arrive at once.
    ///
    /// - Waiting is an await, in the order writes asked, and never a blocked thread. A request
    ///   abandoned while it waits, or while it holds the turn, gives it up.
    /// - It is taken BEFORE a layer's `write` lock, and no holder of that lock asks for it: a
    ///   take, a settle and a sweep take only their layer's. Nothing a write issues while it
    ///   holds the turn is itself a write that takes it (it reads the entries it names).
    /// - No read asks for it.
    pub(crate) async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    pub(crate) fn lobby_rate(&self) -> &LobbyRate {
        &self.lobby_rate
    }

    /// The layers, by name.
    pub fn layers(&self) -> &BTreeMap<String, Arc<LayerState>> {
        &self.layers
    }

    /// One layer.
    pub fn layer(&self, name: &str) -> Option<&Arc<LayerState>> {
        self.layers.get(name)
    }

    /// The time budget every tuplespace layer's `rd match=` runs within: ONE per host, from
    /// [`config::load_match_budget`], cloned into each layer, so its
    /// [`overdue_evaluations`](EvaluationBudget::overdue_evaluations) counts the templates
    /// still running after their callers were answered across every layer, and its
    /// `max_overdue` refuses the next one, in any layer, while that many are (ledger #1362).
    pub fn match_budget(&self) -> &EvaluationBudget {
        &self.match_budget
    }

    /// The byte budget of every entries answer, from [`config::load_entries_budget`].
    pub fn entries_budget(&self) -> Option<usize> {
        self.entries_budget
    }

    /// The host's own JSON-LD processor, which every layer's JSON-LD faces compact through.
    pub(crate) fn json(&self) -> &Egress {
        &self.json
    }

    /// Every feed layer's one shared copy (ledger #3284).
    pub(crate) fn feeds(&self) -> &FeedShare {
        &self.feeds
    }

    /// How many of `layer`'s reads the host has computed rather than served from its one shared
    /// copy: the default `entries` page and the `graph` once each for every publish, and a
    /// read no earlier read has asked for. Every other read, by any reader, is served from the
    /// copy, so this stays still no matter how many read. Zero for a layer that is not a feed.
    pub fn feed_computations(&self, layer: &str) -> u64 {
        self.feeds.computed(layer)
    }

    /// The change signal every feed append bumps, and every settle of a lease (`done` or
    /// `renew`), which appends nothing: a host's lease loop waits on it to learn that a take
    /// or a renew may have made an earlier [`next_lapse`](Self::next_lapse).
    pub fn notify(&self) -> &Notify {
        &self.notify
    }

    /// The participants graph, read now.
    pub fn participants(&self) -> Result<Participants, ConfigError> {
        config::load_participants(&self.config_dir)
    }

    /// The manifests, read now and checked against this host's layers.
    pub fn collabs(&self) -> Result<BTreeMap<String, config::Manifest>, ConfigError> {
        self.collabs_with(&self.participants()?)
    }

    /// The manifests, read now and checked against this host's layers and `participants`
    /// (one reading of the participants graph, for a caller that also serves it).
    pub(crate) fn collabs_with(
        &self,
        participants: &Participants,
    ) -> Result<BTreeMap<String, config::Manifest>, ConfigError> {
        let defs = self.committed_layers.read().expect("committed layers lock");
        config::load_collabs(&self.config_dir, &defs, participants)
    }
}

/// Milliseconds since the epoch, by the system clock: for the moments no kernel clock reaches
/// (a host opening, a door's connection).
fn system_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Compile a layer's shapes the way admission will use them, by validating an empty graph
/// against them: shapes the validator cannot compile would admit nothing, so they stop the
/// host at open rather than refusing every write later.
fn compile_shapes(def: &LayerDef) -> Result<(), String> {
    ikigai_shacl::validate_report("", &def.shapes)
        .map(|_| ())
        .map_err(|e| format!("the validator cannot compile its shapes ({e})"))
}

/// Take `<state>/`[`LOCK_FILE`] exclusively, creating the directory and the file as needed,
/// and write this process's id into it. The lock is advisory and released by the operating
/// system when the file is closed, so a crashed host never leaves a directory locked: the
/// file it leaves behind is only a stale pid, overwritten by the next host.
fn lock_state(state_dir: &Path) -> Result<File, String> {
    at_rest::private_dir(state_dir)?;
    let path = state_dir.join(LOCK_FILE);
    // Never truncated on open: until the lock is ours, the pid in it is the holder's.
    let mut file = at_rest::private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let mut held = String::new();
            let holder = match file.read_to_string(&mut held) {
                Ok(_) if !held.trim().is_empty() => format!("pid {}", held.trim()),
                // The holder has not written its pid yet, or the platform's lock is
                // mandatory and refuses the read.
                _ => "a pid it has not written".to_string(),
            };
            return Err(format!(
                "state directory {} is held by another layer host ({holder}, {}): one host per \
                 state directory, since the lock that keeps each feed gapless is in-process",
                state_dir.display(),
                path.display()
            ));
        }
        Err(TryLockError::Error(e)) => {
            return Err(format!("lock {}: {e}", path.display()));
        }
    }
    file.set_len(0)
        .and_then(|()| file.seek(SeekFrom::Start(0)))
        .and_then(|_| writeln!(file, "{}", std::process::id()))
        .and_then(|()| file.flush())
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(file)
}

/// Refuse a state directory whose layers hold any plaintext file, naming one: state written
/// before it was sealed at rest is sealed by one open with [`Migration::Reseal`], never read as
/// if it were. Intray's `.err` notes (an id and a fixed sentence, written by intray itself when
/// it quarantines a tuple) are not layer state.
fn refuse_plaintext<'a>(
    state_dir: &Path,
    layers: impl Iterator<Item = &'a String>,
) -> Result<(), String> {
    let mut found = Vec::new();
    for name in layers {
        let mut dirs = vec![state_dir.join(name)];
        while let Some(dir) = dirs.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("read {}: {e}", dir.display())),
            };
            for entry in entries {
                let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
                let path = entry.path();
                let kind = entry
                    .file_type()
                    .map_err(|e| format!("stat {}: {e}", path.display()))?;
                if kind.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if !kind.is_file() || path.extension().is_some_and(|x| x == "err") {
                    continue;
                }
                let plaintext = if path.file_name().is_some_and(|n| n == "feed.log") {
                    let bytes = std::fs::read(&path)
                        .map_err(|e| format!("read {}: {e}", path.display()))?;
                    at_rest::feed_is_plaintext(&String::from_utf8_lossy(&bytes))
                } else {
                    let mut head = Vec::with_capacity(at_rest::MAGIC.len());
                    File::open(&path)
                        .and_then(|file| {
                            file.take(at_rest::MAGIC.len() as u64)
                                .read_to_end(&mut head)
                        })
                        .map_err(|e| format!("read {}: {e}", path.display()))?;
                    at_rest::is_plaintext(&head)
                };
                if plaintext {
                    found.push(path);
                }
            }
        }
    }
    match found.first() {
        None => Ok(()),
        Some(first) => Err(format!(
            "state directory {} holds {} plaintext file(s), {} among them: layer state is sealed \
             at rest (ledger #2011), so open the host once with the migration option \
             (`Migration::Reseal`) to seal them in place",
            state_dir.display(),
            found.len(),
            first.display()
        )),
    }
}

/// Every regular file under a layer's directory but intray's `.err` notes (an id and a fixed
/// sentence, never sealed): what the upgrade checks before copying the state directory.
fn layer_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("read {}: {e}", dir.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", dir.display()))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|e| format!("stat {}: {e}", path.display()))?;
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() && path.extension().is_none_or(|x| x != "err") {
                found.push(path);
            }
        }
    }
    Ok(found)
}

/// Seal again everything in a layer's state not sealed to the current identity (opened with
/// a sealer that accepts plaintext). Answers how many files it rewrote or removed.
fn reseal_layer(state: &LayerState) -> Result<usize, String> {
    let mut changed = match &state.model {
        ModelState::Channel(channel) => channel.read().expect("channel lock").reseal()?,
        ModelState::Tuplespace(space) => space.reseal()?,
    };
    if state.feed.lock().expect("feed lock").reseal()? {
        changed += 1;
    }
    Ok(changed)
}

fn open_layer(
    def: LayerDef,
    dir: &Path,
    budget: EvaluationBudget,
    egress: serde_json::Value,
    sealer: &Sealer,
) -> Result<LayerState, String> {
    at_rest::private_dir(dir)?;
    let feed_path = dir.join("feed.log");
    feed::touch(&feed_path)?;
    let mut feed = FeedLog::open(&feed_path, sealer)?;
    let model = match def.model {
        Model::Channel => {
            let channel = Channel::open(&def, dir, sealer)?;
            // The entry file is written before its feed event, so a crash between the two
            // leaves entries the feed does not list. They were never acknowledged, but
            // they are stored and numbered: log them now, in order, so the feed stays the
            // complete, gapless record of the layer.
            let logged = feed.last();
            for meta in channel.entries().iter().filter(|m| m.seq > logged) {
                if meta.seq != feed.last() + 1 {
                    return Err(format!(
                        "entry {} has sequence {} but the feed ends at {}: a gap no repair \
                         can close",
                        meta.iri,
                        meta.seq,
                        feed.last()
                    ));
                }
                feed.append(Event {
                    sweep: None,
                    seq: meta.seq,
                    time: meta.created.clone(),
                    kind: "say".into(),
                    iri: meta.iri.clone(),
                    by: meta.author.clone(),
                })?;
            }
            ModelState::Channel(RwLock::new(channel))
        }
        Model::Tuplespace => {
            let logged: Vec<String> = feed
                .events()
                .iter()
                .filter(|e| e.kind == "out")
                .map(|e| e.iri.clone())
                .collect();
            let (space, stored) = Tuplespace::open_with_budget(&def, dir, &logged, budget, sealer)?;
            // A drop or a take is stored before its feed event (a tuple is in the space, a
            // receipt is committed), so a crash between the two leaves events the feed has
            // not logged: log them now, in order, as the channel does.
            let logged_to = feed.last();
            for event in stored.into_iter().filter(|e| e.seq > logged_to) {
                if event.seq != feed.last() + 1 {
                    return Err(format!(
                        "{} `{}` has sequence {} but the feed ends at {}: a gap no repair \
                         can close",
                        event.kind,
                        event.iri,
                        event.seq,
                        feed.last()
                    ));
                }
                feed.append(event)?;
            }
            if let Some(event) = feed.events().iter().rev().find(|e| e.sweep.is_some()) {
                space.expire(
                    &event.sweep.as_ref().expect("sweep event").before,
                    event.seq,
                )?;
            }
            ModelState::Tuplespace(space)
        }
    };
    Ok(LayerState {
        def,
        write: futures::lock::Mutex::new(()),
        feed: Mutex::new(feed),
        model,
        egress,
    })
}

#[cfg(test)]
#[path = "../tests/match_budget/timeout.rs"]
mod match_budget_tests;
