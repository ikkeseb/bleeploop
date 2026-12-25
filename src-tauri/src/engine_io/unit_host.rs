//! OWNS: the chain units' handshake with the engine (E2, `docs/unit-contract.md` §2, §3): the table of
//! installs (one row per [`UnitHost`], its install token, its mailbox), each install's port messages as
//! [`Op`]s settled from the slot's `Event::Seat`s, the gate that holds a unit's commands while it
//! reseats, and the rebuild's handoff of every row to the new engine. The model of the chains (what the
//! UI reads) is `chain.rs`; the Tauri commands are `chain_cmds.rs`.
//!
//! Identity is per install, completion per operation: every [`UnitHost`] has an install token the
//! engine carries and hands back with the box and why it left (`lf_engine::Left`); every port message
//! is an [`Op`] settled from the slot's seat answers, which come in message order. A rebuild is settled
//! from the old engine's own state (its chains, its owed param answers, its unapplied unit commands),
//! never from its event ring. The legacy slot path keeps its code: [`super::SlotHost`] stays, an
//! adapter over this table (`Spec::Legacy`), until activation deletes it.

// Windows-only legacy slot methods are unused on Linux, and chain-only items are unused in Windows
// release builds where `chain_*` commands are not registered in `lib.rs`.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::grid::Frame;
use lf_engine::{
    ChainSeat, Command, Engine, Event, Incoming, InstallToken, Left, Returned, SeatOp, SeatRefusal, SlotPort,
    TimedCommand, UnitId, UnitKind, UnitParam, UnitProcessor, MAX_UNITS, SLOT_COUNT,
};
use rtrb::Consumer;

use super::chain::{Arrival, GateStatus, Model, PendingKind, PendingOp, PlateState, PluginRef};
use super::settings::Settings;
use super::{lock_at, Core, Ends, EngineHost, LockSite};

/// A unit on its way into or out of the engine.
pub type Unit = Box<dyn UnitProcessor>;

/// The engine terms a unit is activated at, read under the slot's port lock (a rebuild writes all
/// three with every port held). [`UnitHost::submit`] refuses stale terms ([`SubmitError::Stale`]) and
/// hands the box back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    pub generation: u64,
    pub rate: u32,
    pub max_block: usize,
}

/// One port message of one install: settled from the slot's `Event::Seat`s, in push order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    install: InstallToken,
    n: u64,
    generation: u64,
    slot: u8,
}

impl Op {
    pub(crate) fn new(install: InstallToken, n: u64, generation: u64, slot: u8) -> Op {
        Op { install, n, generation, slot }
    }

    pub(crate) fn install(self) -> InstallToken {
        self.install
    }

    pub(crate) fn n(self) -> u64 {
        self.n
    }

    pub(crate) fn generation(self) -> u64 {
        self.generation
    }

    pub(crate) fn slot(self) -> u8 {
        self.slot
    }
}

/// Where an [`Op`] stands ([`UnitHost::poll`], [`EngineHost::wait_op`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpState {
    Pending,
    /// The engine answered `Waiting`: held in its port until no capture holds the alignment; a second
    /// answer resolves it.
    Held,
    Applied,
    Refused(SeatRefusal),
    /// An install the old engine never applied: its box is in the mailbox as [`Back::Evicted`], and the
    /// owner submits again at the new [`Terms`].
    Rebuilt,
}

/// A box in a row's mailbox ([`UnitHost::take_back`]), every owner turn.
pub enum Back {
    /// The id ended: a removal, or a source another id replaced. Arrives unasked: straight to teardown.
    Removed(Unit),
    /// A reload took its seat. Arrives unasked: straight to teardown.
    Superseded(Unit),
    /// A withdrawal took it; its seat stays. Re-activate at [`UnitHost::terms`] and submit again.
    Withdrawn { unit: Unit, bypassed: bool },
    /// A rebuild took it. Re-activate at [`UnitHost::terms`] and submit again.
    Evicted { unit: Unit, bypassed: bool },
    /// Its install was refused (never started or stopped).
    Refused { unit: Unit, why: SeatRefusal },
    /// A removal of a seat with no unit in the engine (parked): nothing comes back; release what the
    /// owner holds.
    Dismissed,
}

/// Leak any unit inside `back` instead of dropping it (a drop calls into a plugin's DLL).
pub(crate) fn forget_back(back: Back) {
    match back {
        Back::Removed(unit)
        | Back::Superseded(unit)
        | Back::Withdrawn { unit, .. }
        | Back::Evicted { unit, .. }
        | Back::Refused { unit, .. } => std::mem::forget(unit),
        Back::Dismissed => {}
    }
}

/// Why [`UnitHost::submit`] or [`UnitHost::withdraw`] sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The terms belong to an engine a rebuild has replaced.
    Stale,
    PortFull,
    /// A reload candidate took over, or this reload candidate was cancelled: send nothing and only receive.
    Superseded,
    /// A newer source already seats at the slot's head after a rebuild: its plate is gone; retire the
    /// unit's tone and tear down.
    Replaced,
    /// A newer source's install is queued after a rebuild and the engine has not answered it yet (it can
    /// still refuse it), whatever is queued behind that install: keep the unit and retry. Should that
    /// install apply, the unit is dismissed (`Back::Dismissed`); refused, the retry seats it. The same while
    /// an exchange that takes the unit out is unanswered ([`EngineHost::exchange`]): sent behind it, a restart
    /// would come back into the new sound.
    Behind,
    /// The host answers what the engine would have, had a rebuild not emptied it: an effect that sat
    /// behind another seat, or behind a newer source now seated, and came back a source is refused its
    /// place (`SeatRefusal::Placement`, `docs/unit-contract.md` §3). The owner parks, as on
    /// [`Back::Refused`]. Also the engine's `Full` and `Latency`, answered before the push: an install that opens a
    /// seat where the queued ops leave the slot full ([`Model::full_for_new_seat`]), or takes its chain
    /// past `max_chain_latency` there ([`Model::latency_over_budget`]).
    Refused(SeatRefusal),
    /// A host add's unit (the rig's restore, [`EngineHost::host_unit`]) came out a source while the slot
    /// has one (one the player put in: at its head, or holding the role while its seat is out of this
    /// engine or a reseat in another role is only queued, `Model::source_role_held`): a host add never
    /// replaces it (D9). Nothing was sent; its owner fails the add (`FailClass::SourceTaken`), before any
    /// seat.
    SourceTaken,
    /// [`UnitHost::submit_before`]'s deadline passed before the install could enter the port: nothing
    /// was sent.
    Late,
    /// A removal is pending or settled for this row: keep the unit and wait for the removal's terminal.
    Removing,
    /// A reload candidate stands for this id: keep a pending restart and retry when the reload ends.
    Reloading,
    Closing,
    NoEngine,
}

/// What a reserved id holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Spec {
    Plugin(PluginRef),
    Builtin { kind: UnitKind, params: Params },
    /// The legacy slot path ([`super::SlotHost`]): a device-minted id per install, as today. In the
    /// table and the model's index arithmetic, never in `chains`.
    Legacy,
}

/// A built-in unit's parameters, in the order they apply.
pub type Params = Vec<(UnitParam, f64)>;

/// What a loaded unit reports onto its plate ([`UnitHost::activated`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Activated {
    pub name: String,
    /// Its role: a source heads a chain and takes no input.
    pub source: bool,
    pub latency: Frame,
}

/// How a removal goes ([`EngineHost::remove_unit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// A failed add's plate: gone at once, nothing sent.
    Plate,
    /// Sent; the plate leaves at its `Applied`.
    Sent(Op),
}

/// Where a row's unit box sits with respect to the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowEngineState {
    Out,
    Queued { generation: u64 },
    Seated { generation: u64 },
    Withdrawing { generation: u64 },
    Removing { generation: u64 },
}

impl RowEngineState {
    pub(crate) fn generation(self) -> Option<u64> {
        match self {
            RowEngineState::Out => None,
            RowEngineState::Queued { generation }
            | RowEngineState::Seated { generation }
            | RowEngineState::Withdrawing { generation }
            | RowEngineState::Removing { generation } => Some(generation),
        }
    }
}

/// Where a row stands with respect to a removal.
pub(crate) enum Leave {
    Staying,
    /// A `Remove` op is pending in the engine: any non-terminal return (`Withdrawn`, `Evicted`,
    /// `Refused`) is held here outside the mailbox until the removal settles (chain rows only;
    /// legacy `SlotHost` rows deliver returning boxes immediately).
    Pending { held: Option<Back> },
    /// Removal settled (or immediate removal / different-id source replacement) while the box was
    /// still in the engine: any late non-terminal box becomes `Back::Removed`, and
    /// `submit`/`withdraw` return `SubmitError::Removing`.
    Settled,
    /// A terminal `Back` (`Removed`, `Superseded`, or `Dismissed`) has already been delivered for
    /// this row: no second terminal may ever be posted.
    Done,
}

impl Leave {
    pub(crate) fn is_leaving(&self) -> bool {
        !matches!(self, Leave::Staying)
    }
}

fn take_nonterminal_unit(back: Back) -> Option<Unit> {
    match back {
        Back::Withdrawn { unit, .. } | Back::Evicted { unit, .. } | Back::Refused { unit, .. } => Some(unit),
        Back::Removed(unit) | Back::Superseded(unit) => Some(unit),
        Back::Dismissed => None,
    }
}

pub(crate) struct Row {
    pub(crate) token: InstallToken,
    pub(crate) id: UnitId,
    pub(crate) slot: usize,
    pub(crate) spec: Spec,
    pub(crate) is_reload: bool,
    pub(crate) superseded: bool,
    pub(crate) abandoned: bool,
    pub(crate) released: bool,
    /// True after `UnitHost::failed` freed `id` on a failed add (before `release`).
    pub(crate) id_freed: bool,
    /// Removal state of this row (pending removal holds non-terminal returns outside `mailbox`).
    pub(crate) leave: Leave,
    pub(crate) in_engine: RowEngineState,
    /// Op number (`Op::n`) of the latest install submitted on this row while it awaits settlement.
    pub(crate) install_op: Option<u64>,
    pub(crate) mailbox: VecDeque<Back>,
    /// Terminal outcomes of ops belonging to this row, kept until the row is released so `poll` stays idempotent.
    pub(crate) settled: BTreeMap<u64, OpState>,
    /// Last settled `Remove` op for this row, handed off on `release` so a concurrent `wait_op` still reads it.
    pub(crate) last_remove_settled: Option<(u64, OpState)>,
    /// Legacy `SlotHost` owner id (0 for chain rows).
    pub(crate) legacy_owner: u64,
    /// The host's shutdown removed this row ([`EngineHost::remove_unit_keeping_tone`]) or a recall
    /// exchanged it ([`EngineHost::exchange`]) and that
    /// removal is the one that ends it: its owner keeps `unit-<id>.tone` where it is
    /// ([`UnitHost::keeps_tone`]), so the unit that comes back under the id (the next launch's restore, a
    /// recall that failed) finds its own tone (`docs/unit-contract.md` § 1).
    /// Set under the state lock where that removal is accepted, before any terminal `Back` it causes, on
    /// every row it may end that no other removal or replacement has taken: the seated row and a live
    /// same-id reload candidate queued ahead of it (whose install, applied, the removal then ends). Cleared
    /// where another cause ends the row first (a source replacement, a refused removal or exchange), and never
    /// set later: a promotion carries nothing over. Every other end retires the tone into the slot's file.
    pub(crate) keep_tone: bool,
}

/// The table: one row per install (two under one id while a reload's candidate stands beside the
/// seated instance), each with its install token and its mailbox. P2 builds it into `Core`.
///
/// - The port's reader, whoever holds its lock, files every `Returned` by token into its row's mailbox.
///   A row with no owner left, or abandoned, leaks its box. Nothing here drops a unit.
/// - The reservation lasts from [`EngineHost::unit`] to [`UnitHost::release`]; the plate leaves at the
///   removal's `Applied`.
/// - Legacy rows (`Spec::Legacy`, a device-minted id per install) are rows like any other.
pub(crate) struct Table {
    rows: Vec<Row>,
    next_token: InstallToken,
    next_legacy_id: UnitId,
    next_legacy_owner: u64,
    /// Returned-box receipts keyed by install op number (`Op::n`): kept until that install op
    /// settles (`on_seat` or `Model::settle_rebuild`), even across owner release or a retry submit.
    received: BTreeMap<u64, (Left, bool)>,
    /// For each live reload candidate token, the specific predecessor row token it was reserved to
    /// replace (`EngineHost::reload_unit`): used on promotion and when `Left::Replaced` arrives
    /// before `Event::Seat` drains.
    reload_predecessor: BTreeMap<InstallToken, InstallToken>,
    /// The unreleased rows an install of which has applied in some engine (its `Event::Seat` drained
    /// `Applied`, or its box came back with a seated verdict: removed, replaced, withdrawn, evicted),
    /// read by [`UnitHost::ever_applied`]. A row's token leaves at its release.
    applied: BTreeSet<InstallToken>,
    /// Why the engine refused a reload candidate, by its token: its row's `settled` goes at `release`,
    /// often before the reload's waiter polls (`chain_cmds::reload_outcome`), which reads the cause
    /// here. Noted only while the candidate is live (a refusal that comes after another cause ended it,
    /// such as a different-id source replacing its unit first, has no reader), and kept, never evicted
    /// by count, until the reload has no reader left ([`Table::forget_reload_refusal`]: the waiting call
    /// as it returns, the sweep that retires a candidate no call waits for, or a call that returns
    /// before leaving it to either). A cause noted after its call returned at shutdown can stay.
    reload_refusals: BTreeMap<InstallToken, SeatRefusal>,
    /// The reload candidates that were promoted (their install applied while they were live), kept past
    /// their row's release as [`Table::reload_refusals`] are and forgotten with them: a candidate can
    /// apply and leave (its unit removed) before the reload's reader polls, which must then not hand
    /// back a tone the candidate's load used ([`Table::reload_applied`]).
    reload_promoted: BTreeSet<InstallToken>,
    /// The installs whose submit found the slot's port full, oldest first, each with when its owner
    /// last retried ([`UnitHost::submit`]): no later push on that slot (another install, a removal, a
    /// move, a withdrawal) takes the last places they need ([`Table::port_claimed_ahead`]). A claim
    /// stands only while its owner keeps retrying: one its owner has not renewed within
    /// [`PORT_CLAIM_LEASE`] lapses (an owner held in a plugin call, re-activating after a restart, or
    /// gone in a panic before its `release`). It also ends when its install enters the port, its submit
    /// ends another way, its row ends or leaves, its owner parks or fails, or a rebuild replaces the
    /// ports; none holds back the shutdown's removals.
    port_claims: VecDeque<(InstallToken, Instant)>,
    /// The rows a host add made ([`EngineHost::host_unit`], the rig's restore, D9): their install never
    /// replaces the slot's source ([`SubmitError::SourceTaken`]). A row's token leaves at its
    /// release.
    host_adds: BTreeSet<InstallToken>,
    /// The installs a recall prepares ahead ([`At::Staged`]), each until its exchange applies
    /// ([`EngineHost::exchange`]) or it ends. Such a row reserves its id and serves its owner as any other; it has
    /// no plate yet, so the feed and the rig record do not show it.
    staged: BTreeMap<InstallToken, Staged>,
}

/// What an install without a plate has reported so far ([`Table::staged`]).
#[derive(Default)]
pub(crate) struct Staged {
    pub(crate) bypassed: bool,
    pub(crate) activated: Option<Activated>,
    pub(crate) params: Option<Params>,
    /// Its box, activated at these terms and submitted as `Op`: waiting for the exchange. `None` while its
    /// owner activates it, and once the exchange is sent: a rebuild that cuts it gives the box back
    /// ([`Back::Evicted`]), and its owner submits it here again.
    unit: Option<(Unit, Terms, Op)>,
}

/// How long a claim on a full port ([`Table::port_claimed_ahead`]) stands without its owner's retry:
/// owners retry every 20 ms (`OWNER_POLL`, `BUILTIN_POLL`), so ten polls.
pub(crate) const PORT_CLAIM_LEASE: Duration = Duration::from_millis(200);

/// The places of one slot's port: lf-engine's `MSG_CAPACITY` (`slots.rs`), which it does not export.
/// Pinned by `chain_tests.rs` `port_places_matches_the_engines_slot_port`.
pub(crate) const PORT_PLACES: usize = 2 * MAX_UNITS;

impl Table {
    pub(crate) fn new() -> Table {
        Table {
            rows: Vec::new(),
            next_token: 1,
            next_legacy_id: 1,
            next_legacy_owner: 1,
            received: BTreeMap::new(),
            reload_predecessor: BTreeMap::new(),
            applied: BTreeSet::new(),
            reload_refusals: BTreeMap::new(),
            reload_promoted: BTreeSet::new(),
            port_claims: VecDeque::new(),
            host_adds: BTreeSet::new(),
            staged: BTreeMap::new(),
        }
    }

    /// Note that an install of row `token` applied in some engine ([`Table::applied`]).
    fn note_applied(&mut self, token: InstallToken) {
        if self.row(token).is_some_and(|r| !r.released) {
            self.applied.insert(token);
        }
    }

    /// Keep why the engine refused reload candidate `token` past its row's release (its first cause).
    fn note_reload_refusal(&mut self, token: InstallToken, why: SeatRefusal) {
        self.reload_refusals.entry(token).or_insert(why);
    }

    /// Why the engine refused reload candidate `token`, if it did (kept past the row's release).
    pub(crate) fn reload_refusal(&self, token: InstallToken) -> Option<SeatRefusal> {
        self.reload_refusals.get(&token).copied()
    }

    /// Whether reload candidate `token` ever applied in some engine, read past its row's release.
    pub(crate) fn reload_applied(&self, token: InstallToken) -> bool {
        self.applied.contains(&token) || self.reload_promoted.contains(&token)
    }

    /// The reload of candidate `token` has no reader left: drop its refusal's cause and its promotion.
    pub(crate) fn forget_reload_refusal(&mut self, token: InstallToken) {
        self.reload_refusals.remove(&token);
        self.reload_promoted.remove(&token);
    }

    /// Whether a push on `slot` by `token` (`None`: a push with no claim of its own) must leave the
    /// port's free places to the installs that claimed them earlier: true while the places the model
    /// can count as free (`PORT_PLACES` less `queued`, the slot's messages not yet answered back,
    /// never more than the port has free) are no more than the live claims ahead of it. A claimant
    /// with none ahead pushes. Drops claims that lapsed or whose row ended first.
    pub(crate) fn port_claimed_ahead(&mut self, slot: usize, token: Option<InstallToken>, queued: usize) -> bool {
        let now = Instant::now();
        let rows = &self.rows;
        let live = |t: InstallToken| {
            rows.iter()
                .find(|r| r.token == t)
                .filter(|r| !r.released && !r.abandoned && !r.superseded && !r.leave.is_leaving())
        };
        self.port_claims
            .retain(|&(t, renewed)| live(t).is_some() && now.saturating_duration_since(renewed) < PORT_CLAIM_LEASE);
        let ahead = self
            .port_claims
            .iter()
            .take_while(|&&(t, _)| Some(t) != token)
            .filter(|&&(t, _)| live(t).is_some_and(|r| r.slot == slot))
            .count();
        ahead > 0 && PORT_PLACES.saturating_sub(queued) <= ahead
    }

    /// `token`'s submit found its slot's port full (or its places claimed ahead of it): it keeps its
    /// place in line, and the retry renews its lease.
    pub(crate) fn claim_port(&mut self, token: InstallToken) {
        let now = Instant::now();
        match self.port_claims.iter_mut().find(|(t, _)| *t == token) {
            Some((_, renewed)) => *renewed = now,
            None => self.port_claims.push_back((token, now)),
        }
    }

    pub(crate) fn release_port_claim(&mut self, token: InstallToken) {
        self.port_claims.retain(|&(t, _)| t != token);
    }

    /// A rebuild replaced the ports: every claim was on a port that is gone.
    pub(crate) fn clear_port_claims(&mut self) {
        self.port_claims.clear();
    }

    pub(crate) fn mint_token(&mut self) -> InstallToken {
        loop {
            let t = self.next_token;
            self.next_token = self.next_token.wrapping_add(1);
            if t != 0 {
                return t;
            }
        }
    }

    /// The staged install under `id`, if one stands.
    fn staged_for(&self, id: UnitId) -> Option<InstallToken> {
        self.staged.keys().copied().find(|&t| self.row(t).is_some_and(|r| r.id == id && !r.id_freed))
    }

    /// Take a staged install's box back to its owner, which activates it again and submits it again.
    fn return_staged(&mut self, token: InstallToken) -> bool {
        let Some(staged) = self.staged.get_mut(&token) else { return false };
        let (Some((unit, ..)), bypassed) = (staged.unit.take(), staged.bypassed) else { return false };
        self.post_back(token, Back::Evicted { unit, bypassed });
        true
    }

    /// The kind of unit and what it reported of an install whose exchange applied: its plate's from here on.
    pub(crate) fn take_staged(&mut self, token: InstallToken) -> Option<(Spec, Staged)> {
        let spec = self.row(token)?.spec.clone();
        self.staged.remove(&token).map(|staged| (spec, staged))
    }

    /// The parameters a staged built-in was built with, which no plate shows yet.
    pub(crate) fn staged_params(&self, id: UnitId) -> Option<Params> {
        self.staged_for(id).and_then(|t| self.staged[&t].params.clone())
    }

    /// End a staged install: its owner tears the plugin down and undoes the files its load wrote. One whose
    /// exchange is under way (the shutdown's alone) ends when the engine gives its box back.
    fn unstage(&mut self, token: InstallToken, keep_tone: bool) {
        let Some(staged) = self.staged.remove(&token) else { return };
        if let Some(row) = self.row_mut(token) {
            if row.in_engine != RowEngineState::Out {
                (row.leave, row.keep_tone) = (Leave::Settled, keep_tone);
                return;
            }
            row.leave = Leave::Done;
        }
        self.post_back(token, staged.unit.map_or(Back::Dismissed, |(unit, ..)| Back::Removed(unit)));
    }

    pub(crate) fn mint_legacy_owner(&mut self) -> u64 {
        loop {
            let o = self.next_legacy_owner;
            self.next_legacy_owner = self.next_legacy_owner.wrapping_add(1);
            if o != 0 {
                return o;
            }
        }
    }

    pub(crate) fn mint_legacy_id(&mut self) -> UnitId {
        loop {
            let id = self.next_legacy_id;
            self.next_legacy_id = self.next_legacy_id.wrapping_add(1);
            if id != 0 && !self.rows.iter().any(|r| r.id == id) {
                return id;
            }
        }
    }

    pub(crate) fn has_any_chain(&self) -> bool {
        self.rows.iter().any(|r| !matches!(r.spec, Spec::Legacy) && !r.released)
    }

    pub(crate) fn has_any_legacy(&self) -> bool {
        self.rows
            .iter()
            .any(|r| matches!(r.spec, Spec::Legacy) && (!r.released || r.in_engine != RowEngineState::Out))
    }

    pub(crate) fn is_id_reserved(&self, id: UnitId) -> bool {
        self.rows.iter().any(|r| r.id == id && !r.released && !r.id_freed)
    }

    pub(crate) fn has_active_row(&self, id: UnitId) -> bool {
        self.rows
            .iter()
            .any(|r| r.id == id && !r.released && !r.abandoned && !r.superseded && !r.id_freed)
    }

    pub(crate) fn has_reload_row(&self, id: UnitId) -> bool {
        self.live_reload_row_for_id(id).is_some()
    }

    /// The live same-id reload candidate for `id` (not released, not superseded), if one stands.
    pub(crate) fn live_reload_row_for_id(&self, id: UnitId) -> Option<InstallToken> {
        self.rows
            .iter()
            .find(|r| r.id == id && r.is_reload && !r.released && !r.superseded)
            .map(|r| r.token)
    }

    pub(crate) fn has_other_reload_row(&self, id: UnitId, exclude_token: InstallToken) -> bool {
        self.rows
            .iter()
            .any(|r| r.id == id && r.token != exclude_token && r.is_reload && !r.released && !r.superseded)
    }

    pub(crate) fn set_reload_predecessor(&mut self, candidate: InstallToken, predecessor: InstallToken) {
        self.reload_predecessor.insert(candidate, predecessor);
    }

    pub(crate) fn is_install_refused(&self, op_n: u64) -> bool {
        matches!(self.received.get(&op_n), Some((Left::Refused(_), _)))
    }

    fn is_reload_of(&self, candidate: InstallToken, predecessor: InstallToken) -> bool {
        self.reload_predecessor.get(&candidate) == Some(&predecessor)
            && self.row(candidate).is_some_and(|r| r.is_reload && !r.released && !r.superseded)
    }

    fn reload_candidate_for(&self, predecessor: InstallToken) -> Option<InstallToken> {
        self.reload_predecessor
            .iter()
            .find_map(|(&cand, &pred)| (pred == predecessor).then_some(cand))
    }

    pub(crate) fn is_superseded(&self, token: InstallToken) -> bool {
        self.row(token).is_some_and(|r| r.superseded)
    }

    pub(crate) fn insert(&mut self, row: Row) {
        self.rows.push(row);
    }

    pub(crate) fn row(&self, token: InstallToken) -> Option<&Row> {
        self.rows.iter().find(|r| r.token == token)
    }

    pub(crate) fn row_mut(&mut self, token: InstallToken) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.token == token)
    }

    pub(crate) fn active_row_for_id(&self, id: UnitId) -> Option<&Row> {
        self.rows
            .iter()
            .find(|r| r.id == id && !r.released && !r.superseded && !r.is_reload && !r.id_freed)
    }

    /// Whether `id`'s row has its box out of every engine, with its owner or in its mailbox: what a first
    /// engine after an interval with none can expect back ([`begin_first_engine`]). A box an eviction
    /// never returned stays in the engine it leaked, and its row in that engine's generation.
    pub(crate) fn box_returned(&self, id: UnitId) -> bool {
        self.active_row_for_id(id).is_some_and(|r| !r.abandoned && r.in_engine == RowEngineState::Out)
    }

    /// Row `token` was submitted to the engine of generation `gen` as `op_n`: it awaits a new answer.
    pub(crate) fn mark_queued(&mut self, token: InstallToken, gen: u64, op_n: u64) {
        if let Some(row) = self.row_mut(token) {
            row.in_engine = RowEngineState::Queued { generation: gen };
            row.install_op = Some(op_n);
        }
    }

    pub(crate) fn install_op(&self, token: InstallToken) -> Option<u64> {
        self.row(token).and_then(|r| r.install_op)
    }

    pub(crate) fn clear_install_op(&mut self, token: InstallToken, op_n: u64) {
        if let Some(row) = self.row_mut(token) {
            if row.install_op == Some(op_n) {
                row.install_op = None;
            }
        }
    }

    pub(crate) fn take_received(&mut self, op_n: u64) -> Option<(Left, bool)> {
        self.received.remove(&op_n)
    }

    pub(crate) fn clear_install_receipt(&mut self, token: InstallToken, op_n: u64) {
        self.received.remove(&op_n);
        self.clear_install_op(token, op_n);
    }

    pub(crate) fn mark_seated(&mut self, token: InstallToken, gen: u64) {
        self.note_applied(token);
        if let Some(row) = self.row_mut(token) {
            if row.in_engine == (RowEngineState::Queued { generation: gen }) {
                row.in_engine = RowEngineState::Seated { generation: gen };
            }
        }
    }

    /// Promote reload candidate `token` to the active row and permanently mark its specific
    /// predecessor row superseded (clearing any pending removal state on that predecessor). A shutdown's
    /// removal pending on the predecessor moves to the candidate (`transfer_remove_to_promoted`); its keep
    /// does not: the candidate got its own where that removal was accepted ([`Row::keep_tone`]), and a
    /// copy here could revive one a replacement cleared after the candidate's terminal `Back`.
    pub(crate) fn promote_reload(&mut self, token: InstallToken) {
        if let Some(pred_tok) = self.reload_predecessor.remove(&token) {
            if let Some(pred) = self.row_mut(pred_tok) {
                pred.superseded = true;
                if let Leave::Pending { held: Some(old) } = std::mem::replace(&mut pred.leave, Leave::Staying) {
                    forget_back(old);
                }
            }
        }
        let live = self.row_mut(token).is_some_and(|row| {
            let live = row.is_reload && !row.released && !row.superseded;
            row.is_reload = false;
            live
        });
        if live {
            self.reload_promoted.insert(token);
        }
        self.note_applied(token);
    }

    /// End a live reload candidate without touching any predecessor row. Returns `true` if `token`
    /// was the active reload candidate (so the caller should cancel the plate's `reloading` state).
    pub(crate) fn fail_reload(&mut self, candidate_token: InstallToken) -> bool {
        self.reload_predecessor.remove(&candidate_token);
        let Some(row) = self.row_mut(candidate_token) else { return false };
        if row.is_reload && !row.released && !row.superseded {
            row.superseded = true;
            true
        } else {
            false
        }
    }

    /// Rule 4 (rebuild): end every reload candidate still in flight (not promoted by step 1) and
    /// return their `(slot, id)` pairs so the model clears `reloading`.
    pub(crate) fn cancel_in_flight_reloads(&mut self) -> Vec<(usize, UnitId)> {
        let mut cancelled = Vec::new();
        for row in &mut self.rows {
            if row.is_reload && !row.released && !row.superseded {
                row.superseded = true;
                self.reload_predecessor.remove(&row.token);
                cancelled.push((row.slot, row.id));
            }
        }
        cancelled
    }

    pub(crate) fn record_settled(&mut self, op: Op, state: OpState) -> bool {
        let Some(row) = self.row_mut(op.install()) else { return false };
        if row.released {
            return false;
        }
        row.settled.insert(op.n(), state);
        if let (true, false, OpState::Refused(why)) = (row.is_reload, row.superseded, state) {
            self.note_reload_refusal(op.install(), why);
        }
        true
    }

    pub(crate) fn note_remove_settled(&mut self, token: InstallToken, op_n: u64, state: OpState) {
        if let Some(row) = self.row_mut(token) {
            row.last_remove_settled = Some((op_n, state));
        }
    }

    pub(crate) fn settled(&self, op: Op) -> Option<OpState> {
        self.row(op.install()).and_then(|r| r.settled.get(&op.n()).copied())
    }

    /// Enter `Leave::Pending` on `token` for a newly sent `Remove` op: adopts any unclaimed
    /// non-terminal return already sitting in `mailbox` into `held` so the owner cannot take it
    /// while the removal is outstanding.
    pub(crate) fn begin_remove(&mut self, token: InstallToken, gen: u64) {
        let Some(row) = self.row_mut(token) else { return };
        if matches!(row.leave, Leave::Done) {
            return;
        }
        let mut held = match std::mem::replace(&mut row.leave, Leave::Staying) {
            Leave::Pending { held } => held,
            Leave::Staying | Leave::Settled | Leave::Done => None,
        };
        if held.is_none() {
            if let Some(idx) = row
                .mailbox
                .iter()
                .position(|b| matches!(b, Back::Withdrawn { .. } | Back::Evicted { .. } | Back::Refused { .. }))
            {
                held = row.mailbox.remove(idx);
            }
        }
        row.leave = Leave::Pending { held };
        if matches!(
            row.in_engine,
            RowEngineState::Queued { generation } | RowEngineState::Seated { generation } if generation == gen
        ) {
            row.in_engine = RowEngineState::Removing { generation: gen };
        }
    }

    /// Transfer pending removal ownership to a reload candidate `token` that just promoted while a
    /// `Remove` op stands behind its install. If `token` already received `Left::Removed` before
    /// `Event::Seat` drained, leave it `Done` so `finish_remove` will not post a duplicate terminal.
    pub(crate) fn transfer_remove_to_promoted(&mut self, token: InstallToken, gen: u64) {
        let already_removed = self.row(token).is_some_and(|r| {
            matches!(r.leave, Leave::Done)
                || (r.in_engine == RowEngineState::Out
                    && r.install_op
                        .and_then(|op_n| self.received.get(&op_n))
                        .is_some_and(|(left, _)| matches!(left, Left::Removed)))
        });
        if already_removed {
            return;
        }
        self.begin_remove(token, gen);
    }

    /// Settle a row whose `Remove` op applied: drains any box held in `Leave::Pending` as
    /// `Back::Removed`; if the box is already `Out` with nothing held, delivers `Back::Dismissed`;
    /// if the box is still in the engine (`in_engine != Out`), transitions to `Leave::Settled` so
    /// `file_returned` converts it to `Back::Removed` on arrival. Never posts a second terminal.
    pub(crate) fn finish_remove(&mut self, token: InstallToken) {
        let Some(row) = self.row_mut(token) else { return };
        let held = match std::mem::replace(&mut row.leave, Leave::Settled) {
            Leave::Pending { held } => held,
            other => {
                row.leave = other;
                return;
            }
        };
        if row.abandoned || row.released || row.superseded {
            row.leave = Leave::Done;
            if let Some(back) = held {
                forget_back(back);
            }
            return;
        }
        if let Some(back) = held {
            row.leave = Leave::Done;
            if let Some(unit) = take_nonterminal_unit(back) {
                row.mailbox.push_back(Back::Removed(unit));
            }
            return;
        }
        if row.in_engine != RowEngineState::Out {
            return;
        }
        row.leave = Leave::Done;
        for back in &mut row.mailbox {
            if matches!(back, Back::Withdrawn { .. } | Back::Evicted { .. } | Back::Refused { .. }) {
                let old = std::mem::replace(back, Back::Dismissed);
                if let Some(unit) = take_nonterminal_unit(old) {
                    *back = Back::Removed(unit);
                    return;
                }
            }
        }
        row.mailbox.push_back(Back::Dismissed);
    }

    /// Settle every live row of `old_id` when another id's install replaced its seat
    /// (`replaces: Some(old_id)`): a parked/withdrawn owner whose box is already `Out` gets
    /// `Back::Dismissed` (or its unclaimed box converted to `Back::Removed`); a row whose box is
    /// still in the engine enters `Leave::Settled` so arrival delivers `Back::Removed`. Never posts
    /// a second terminal once `Leave::Done` has been reached. `keep_tone`: an exchange took it
    /// ([`Row::keep_tone`]), not a source.
    pub(crate) fn finish_replaced(&mut self, old_id: UnitId, keep_tone: bool) {
        for row in &mut self.rows {
            if row.id != old_id || row.released || row.abandoned || row.superseded {
                continue;
            }
            if row.is_reload {
                row.superseded = true;
                self.reload_predecessor.remove(&row.token);
                continue;
            }
            if matches!(row.leave, Leave::Done) {
                continue;
            }
            // The replacement ends this row, not a shutdown's removal queued behind it.
            row.keep_tone = keep_tone;
            let held = match std::mem::replace(&mut row.leave, Leave::Settled) {
                Leave::Pending { held } => held,
                Leave::Staying | Leave::Settled | Leave::Done => None,
            };
            if let Some(back) = held {
                row.leave = Leave::Done;
                if let Some(unit) = take_nonterminal_unit(back) {
                    row.mailbox.push_back(Back::Removed(unit));
                }
                continue;
            }
            if row.in_engine != RowEngineState::Out {
                continue;
            }
            row.leave = Leave::Done;
            let mut converted = false;
            for back in &mut row.mailbox {
                if matches!(back, Back::Withdrawn { .. } | Back::Evicted { .. } | Back::Refused { .. }) {
                    let old = std::mem::replace(back, Back::Dismissed);
                    if let Some(unit) = take_nonterminal_unit(old) {
                        *back = Back::Removed(unit);
                        converted = true;
                        break;
                    }
                }
            }
            if !converted {
                row.mailbox.push_back(Back::Dismissed);
            }
        }
    }

    /// An exchange that takes `ids` was sent (`keep`), or came to nothing: the rows it ends keep their tones
    /// ([`Row::keep_tone`]). One another cause has taken keeps that cause's end.
    pub(crate) fn keep_tones(&mut self, ids: &[UnitId], keep: bool) {
        for row in self.rows.iter_mut().filter(|r| ids.contains(&r.id) && matches!(r.leave, Leave::Staying)) {
            row.keep_tone = keep;
        }
    }

    pub(crate) fn cancel_remove(&mut self, token: InstallToken) {
        let Some(row) = self.row_mut(token) else { return };
        let held = match std::mem::replace(&mut row.leave, Leave::Staying) {
            Leave::Pending { held } => held,
            other => {
                row.leave = other;
                return;
            }
        };
        // A refused removal ended nothing: a shutdown's keep goes with it.
        row.keep_tone = false;
        if let Some(back) = held {
            if row.abandoned || row.released {
                forget_back(back);
            } else {
                row.mailbox.push_back(back);
            }
        }
    }

    pub(crate) fn post_back(&mut self, token: InstallToken, back: Back) {
        if let Some(row) = self.row_mut(token) {
            if row.abandoned || row.released {
                forget_back(back);
            } else {
                row.mailbox.push_back(back);
            }
        } else {
            forget_back(back);
        }
    }

    /// File a box returned by `SlotPort::returned_unit` during normal operation.
    pub(crate) fn file_returned(&mut self, slot: usize, ret: Returned) {
        self.file_returned_rebuild(slot, ret, false);
    }

    /// File a box returned by `SlotPort::returned_unit` (normal or during rebuild).
    pub(crate) fn file_returned_rebuild(&mut self, slot: usize, ret: Returned, pending_remove: bool) {
        self.file_returned_inner(slot, ret, None, pending_remove);
    }

    fn file_returned_inner(
        &mut self,
        slot: usize,
        ret: Returned,
        model: Option<&mut Model>,
        pending_remove: bool,
    ) {
        let Some(pos) = self.rows.iter().position(|r| r.token == ret.token) else {
            log::warn!("[engine_io] slot {slot}: returned unit id={} token={} has no row; leaking it", ret.id, ret.token);
            std::mem::forget(ret.unit);
            return;
        };
        let install_op = {
            let row = &mut self.rows[pos];
            row.in_engine = RowEngineState::Out;
            row.install_op
        };
        if let Some(op_n) = install_op {
            self.received.insert(op_n, (ret.left, ret.bypassed));
        }
        let row = &mut self.rows[pos];
        if row.abandoned || row.released {
            log::warn!("[engine_io] slot {slot}: an abandoned or released unit (id={}) came back; leaking it", ret.id);
            std::mem::forget(ret.unit);
            if row.released {
                self.rows.remove(pos);
                self.reload_predecessor.remove(&ret.token);
            }
            return;
        }
        if matches!(ret.left, Left::Removed | Left::Replaced | Left::Withdrawn | Left::Evicted) {
            self.applied.insert(ret.token);
        }

        // A reload candidate's install refusal always surfaces as `Back::Refused`, never `Superseded`
        // or `Removed`, even if `Event::Seat(Refused)` drained first or a removal was queued behind it.
        if self.rows[pos].is_reload {
            if let Left::Refused(why) = ret.left {
                // Kept for the reload's reader only while the candidate is live: one another cause ended
                // first (its unit replaced or removed ahead of it) was read as that, or will be.
                if !self.rows[pos].superseded {
                    self.note_reload_refusal(ret.token, why);
                }
                self.rows[pos].mailbox.push_back(Back::Refused { unit: ret.unit, why });
                return;
            }
        }

        // `Left::Replaced` means "superseded by the reload" only when this row's reload candidate is
        // the first non-refused install replacing `ret.id` in the engine's order (or already promoted).
        // When a different-id install replacing `ret.id` is queued ahead of the candidate, it removed
        // this row: deliver `Back::Removed` and end the doomed reload candidate.
        let replaced_by_reload = if matches!(ret.left, Left::Replaced) {
            if self.rows[pos].superseded {
                true
            } else if let Some(m) = model.as_deref() {
                match m.first_pending_replacer(slot, ret.id, self) {
                    Some((cand_token, true)) => self.is_reload_of(cand_token, ret.token),
                    _ => false,
                }
            } else {
                false
            }
        } else {
            false
        };
        let row = &mut self.rows[pos];
        if row.superseded || replaced_by_reload {
            row.superseded = true;
            if matches!(row.leave, Leave::Done) {
                std::mem::forget(ret.unit);
                return;
            }
            if let Leave::Pending { held: Some(old) } = std::mem::replace(&mut row.leave, Leave::Done) {
                forget_back(old);
            }
            row.mailbox.push_back(Back::Superseded(ret.unit));
            return;
        }

        // Terminal engine causes deliver `Back::Removed` immediately and mark `Leave::Done`.
        if matches!(ret.left, Left::Removed | Left::Replaced) {
            let replaced = matches!(ret.left, Left::Replaced);
            if matches!(row.leave, Leave::Done) {
                std::mem::forget(ret.unit);
            } else {
                if replaced {
                    // A source replacement ahead of a shutdown's removal ends the row: it retires.
                    row.keep_tone = false;
                }
                if let Leave::Pending { held: Some(old) } = std::mem::replace(&mut row.leave, Leave::Done) {
                    forget_back(old);
                }
                row.mailbox.push_back(Back::Removed(ret.unit));
            }
            if replaced {
                if let Some(cand) = self.reload_candidate_for(ret.token) {
                    if self.fail_reload(cand) {
                        if let Some(m) = model {
                            m.cancel_reloading(slot, ret.id);
                        }
                    }
                }
            }
            return;
        }

        if pending_remove {
            if matches!(row.leave, Leave::Done) {
                std::mem::forget(ret.unit);
                return;
            }
            if let Leave::Pending { held: Some(old) } = std::mem::replace(&mut row.leave, Leave::Done) {
                forget_back(old);
            }
            row.mailbox.push_back(Back::Removed(ret.unit));
            return;
        }

        let nonterminal = match ret.left {
            Left::Withdrawn => Back::Withdrawn { unit: ret.unit, bypassed: ret.bypassed },
            Left::Evicted | Left::Unsent => Back::Evicted { unit: ret.unit, bypassed: ret.bypassed },
            Left::Refused(why) => Back::Refused { unit: ret.unit, why },
            Left::Removed | Left::Replaced => unreachable!(),
        };
        // Legacy `SlotHost` rows never hold boxes outside the mailbox: a returning box under a
        // pending removal is delivered immediately so teardown recovers it without waiting.
        if matches!(row.spec, Spec::Legacy) {
            match &mut row.leave {
                Leave::Pending { .. } | Leave::Settled => {
                    row.leave = Leave::Done;
                    if let Some(unit) = take_nonterminal_unit(nonterminal) {
                        row.mailbox.push_back(Back::Removed(unit));
                    }
                }
                Leave::Staying => {
                    row.mailbox.push_back(nonterminal);
                }
                Leave::Done => {
                    forget_back(nonterminal);
                }
            }
            return;
        }
        match &mut row.leave {
            Leave::Pending { held } => {
                if let Some(old) = held.replace(nonterminal) {
                    forget_back(old);
                }
            }
            Leave::Settled => {
                row.leave = Leave::Done;
                if let Some(unit) = take_nonterminal_unit(nonterminal) {
                    row.mailbox.push_back(Back::Removed(unit));
                }
            }
            Leave::Staying => {
                row.mailbox.push_back(nonterminal);
            }
            Leave::Done => {
                forget_back(nonterminal);
            }
        }
    }

    /// Drain every returned box on `port` into the table's mailboxes (legacy callers).
    pub(crate) fn reap_port(&mut self, slot: usize, port: &mut SlotPort) {
        while let Some(ret) = port.returned_unit() {
            self.file_returned(slot, ret);
        }
    }

    /// Drain every returned box on `port` into the table's mailboxes, reading `model`'s pending
    /// queue order to classify `Left::Replaced` against queued reload candidates.
    pub(crate) fn reap_port_with_model(&mut self, slot: usize, port: &mut SlotPort, model: &mut Model) {
        while let Some(ret) = port.returned_unit() {
            self.file_returned_inner(slot, ret, Some(model), false);
        }
    }

    /// How many rows the table says are still in `gen` (or queued for `gen`), excluding tokens
    /// already collected in `returned`.
    pub(crate) fn remaining_in_engine(&self, gen: u64, returned: &[(usize, Returned)]) -> usize {
        let seen: BTreeSet<InstallToken> = returned.iter().map(|(_, r)| r.token).collect();
        self.rows
            .iter()
            .filter(|r| r.in_engine.generation() == Some(gen) && !seen.contains(&r.token))
            .count()
    }

    /// Release row `token`: leak any unclaimed boxes in its mailbox, drop its settled op outcomes,
    /// and remove the row immediately if its box is already out of the engine (otherwise keep as a
    /// tombstone so a late box leaks). Returns the row's last settled `Remove` op, if any, so a
    /// concurrent `wait_op` caller can still read it.
    pub(crate) fn release_row(&mut self, token: InstallToken) -> Option<(u64, OpState)> {
        self.reload_predecessor.remove(&token);
        self.applied.remove(&token);
        self.host_adds.remove(&token);
        if let Some((unit, ..)) = self.staged.remove(&token).and_then(|s| s.unit) {
            std::mem::forget(unit);
        }
        let pos = self.rows.iter().position(|r| r.token == token)?;
        let row = &mut self.rows[pos];
        row.released = true;
        row.settled.clear();
        let remove_settled = row.last_remove_settled.take();
        if let Leave::Pending { held } = &mut row.leave {
            if let Some(back) = held.take() {
                forget_back(back);
            }
        }
        while let Some(back) = row.mailbox.pop_front() {
            forget_back(back);
        }
        if row.in_engine == RowEngineState::Out {
            self.rows.remove(pos);
        }
        remove_settled
    }

    /// Abandon row `token`: leak any boxes already waiting and mark it so any future box leaks.
    pub(crate) fn abandon_row(&mut self, token: InstallToken) {
        self.reload_predecessor.remove(&token);
        let Some(pos) = self.rows.iter().position(|r| r.token == token) else { return };
        let row = &mut self.rows[pos];
        row.abandoned = true;
        if let Leave::Pending { held } = &mut row.leave {
            if let Some(back) = held.take() {
                forget_back(back);
            }
        }
        while let Some(back) = row.mailbox.pop_front() {
            forget_back(back);
        }
        if row.released && row.in_engine == RowEngineState::Out {
            self.rows.remove(pos);
        }
    }

    // --- Legacy SlotHost helpers ---

    /// Whether `slot` holds any live legacy row (including an abandoned unit still in the engine).
    pub(crate) fn legacy_slot_occupied(&self, slot: usize) -> bool {
        self.rows.iter().any(|r| {
            r.slot == slot
                && matches!(r.spec, Spec::Legacy)
                && (!r.released || r.in_engine != RowEngineState::Out)
        })
    }

    /// Whether `slot` currently has any seated/queued row (legacy or chain), used by `probe.rs`.
    pub(crate) fn slot_occupied(&self, slot: usize) -> bool {
        self.rows.iter().any(|r| {
            r.slot == slot && !r.abandoned && !r.released && r.in_engine != RowEngineState::Out
        })
    }

    pub(crate) fn legacy_row_of_owner(&self, slot: usize, owner: u64) -> Option<&Row> {
        self.rows.iter().find(|r| {
            r.slot == slot
                && matches!(r.spec, Spec::Legacy)
                && r.legacy_owner == owner
                && !r.abandoned
                && !r.released
        })
    }

    pub(crate) fn legacy_row_of_owner_mut(&mut self, slot: usize, owner: u64) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| {
            r.slot == slot
                && matches!(r.spec, Spec::Legacy)
                && r.legacy_owner == owner
                && !r.abandoned
                && !r.released
        })
    }

    #[cfg(test)]
    pub(crate) fn legacy_has_evicted(&self, slot: usize) -> bool {
        self.rows.iter().any(|r| {
            r.slot == slot && matches!(r.spec, Spec::Legacy) && !r.abandoned && !r.released && !r.mailbox.is_empty()
        })
    }

    #[cfg(test)]
    pub(crate) fn legacy_unit_id(&self, slot: usize) -> UnitId {
        self.rows
            .iter()
            .find(|r| r.slot == slot && matches!(r.spec, Spec::Legacy) && !r.abandoned && !r.released)
            .map_or(0, |r| r.id)
    }
}

/// A unit command held back from the ring (`SetUnitBypass`, `SetUnitParam`, `ToggleUnit`:
/// `Command::unit`), or a kind toggle (`Toggle::Units`: `Command::kind_toggle`), in one send order. A
/// unit command goes to the ring unless its id is reseating, or the gate already holds one for it or a
/// kind toggle; a kind toggle goes unless the gate holds anything, or a plate of its kind is reseating
/// (it switches every unit of the kind, so it waits until each is back: `docs/unit-contract.md` §2). So
/// no command overtakes a kind toggle sent before it, and a kind toggle overtakes nothing. The gate
/// survives a second rebuild and is flushed only by [`flush_gate_locked`] (the feed's tick, and every send
/// while it holds anything, so a held entry that may go takes a freed ring slot before the send). A row not submitted
/// [`GATE_DEADLINE`] after a swap reads `failed`, and its commands drop; a later submit still seats it
/// (its terms fence it).
pub(crate) struct Gate {
    /// Every held command, oldest first.
    held: VecDeque<TimedCommand>,
}

/// What the gate holds: a unit command or a kind toggle.
fn gated(command: &Command) -> bool {
    command.unit().is_some() || command.kind_toggle().is_some()
}

impl Gate {
    pub(crate) fn new() -> Gate {
        Gate { held: VecDeque::new() }
    }

    pub(crate) fn has(&self, id: UnitId) -> bool {
        self.held.iter().any(|c| c.command.unit() == Some(id))
    }

    /// Whether a kind toggle waits here: every unit command sent after it waits behind it.
    pub(crate) fn holds_kind_toggle(&self) -> bool {
        self.held.iter().any(|c| c.command.kind_toggle().is_some())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Hold `command` (a unit command or a kind toggle) behind everything held.
    pub(crate) fn push(&mut self, command: TimedCommand) {
        debug_assert!(gated(&command.command), "the gate holds unit commands and kind toggles only");
        self.held.push_back(command);
    }

    pub(crate) fn drop_id(&mut self, id: UnitId) -> u64 {
        let before = self.held.len();
        self.held.retain(|c| c.command.unit() != Some(id));
        (before - self.held.len()) as u64
    }

    /// Rebuild the gate: the old engine's unapplied unit commands and kind toggles (its table, then its
    /// ring), the old gate, and the input path's unsent ones, in that order, which is their send order:
    /// a command reached the old ring only when nothing it must follow was held.
    pub(crate) fn on_rebuild(
        &mut self,
        old_unapplied: impl IntoIterator<Item = Command>,
        midi_unsent: impl IntoIterator<Item = Command>,
    ) {
        let old_gate = std::mem::take(&mut self.held);
        let fresh = |command: Command| TimedCommand { frame: None, command };
        self.held.extend(old_unapplied.into_iter().filter(gated).map(fresh));
        self.held.extend(old_gate);
        self.held.extend(midi_unsent.into_iter().filter(gated).map(fresh));
    }
}

/// The table, model and gate under one lock (`Core::state`).
/// Lock order: ports → settings → ends → stash → state; nothing is taken under `state`.
pub(crate) struct HostState {
    pub(crate) table: Table,
    pub(crate) model: Model,
    pub(crate) gate: Gate,
    pub(crate) gate_deadline: Duration,
}

impl HostState {
    pub(crate) fn new() -> HostState {
        HostState {
            table: Table::new(),
            model: Model::new(),
            gate: Gate::new(),
            gate_deadline: GATE_DEADLINE,
        }
    }

    pub(crate) fn poll(&self, op: Op) -> OpState {
        self.model.poll(&self.table, op)
    }

    pub(crate) fn reap_port(&mut self, slot: usize, port: &mut SlotPort) {
        self.table.reap_port_with_model(slot, port, &mut self.model);
    }
}

/// How long after a swap a row may go unsubmitted before its plate reads `failed` and its gated
/// commands drop: the legacy load's bound (`host::engine_slot`'s `LOAD_TIMEOUT`).
pub(crate) const GATE_DEADLINE: Duration = Duration::from_secs(15);

/// Send the gate's commands whose id is seated, drop and count those whose id is gone, keep the rest;
/// a full ring leaves the rest for the next call. Called where `settings`, `ends` and `state` are
/// already held (lock order: ports → settings → ends → state; nothing is taken under `state`).
///
/// Returns true when an entry that may go found the ring full: the next free slot is its, so a caller
/// about to push something else refuses that instead (`push_all`).
pub(crate) fn flush_gate_locked(core: &Core, settings: &mut Settings, ends: &mut Ends, state: &mut HostState) -> bool {
    let now = Instant::now();
    let expired = state.model.expire_reseats(now, state.gate_deadline);
    for id in expired {
        let n = state.gate.drop_id(id);
        if n > 0 {
            core.gate_dropped.fetch_add(n, Relaxed);
        }
    }
    if state.gate.is_empty() {
        return false;
    }
    // In send order. Every entry before `i` is still held (a sent or dropped one leaves the gate), so a
    // kind toggle goes only from the front, and a unit command only past no held entry of its own id
    // and no held kind toggle.
    let HostState { gate, model, .. } = state;
    let mut held_ids: Vec<UnitId> = Vec::new();
    let mut toggle_held = false;
    let mut i = 0;
    while let Some(&cmd) = gate.held.get(i) {
        let send = match (cmd.command.unit(), cmd.command.kind_toggle()) {
            (Some(id), _) => match model.unit_gate_status(id) {
                GateStatus::Seated => !toggle_held && !held_ids.contains(&id),
                GateStatus::Reseating => false,
                GateStatus::Gone => {
                    // None of the id's entries is before `i`: the first one met drops them all.
                    let n = gate.drop_id(id);
                    core.gate_dropped.fetch_add(n, Relaxed);
                    continue;
                }
            },
            (None, Some(kind)) => i == 0 && !model.kind_reseating(kind),
            (None, None) => unreachable!("the gate holds unit commands and kind toggles only"),
        };
        if !send {
            match cmd.command.unit() {
                Some(id) => held_ids.push(id),
                None => toggle_held = true,
            }
            i += 1;
            continue;
        }
        if ends.commands.push(cmd).is_err() {
            core.counters.commands_full.fetch_add(1, Relaxed);
            return true;
        }
        gate.held.remove(i);
        ends.pushed += 1;
        settings.record(&cmd.command);
        settings.pushed(&cmd.command);
    }
    false
}

/// What [`admit`] did with a command a sender is about to push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admit {
    /// Neither a unit command nor a kind toggle, or one the gate lets go now: the sender pushes it.
    Pass,
    /// Held in the gate, behind what it must follow: the sender pushes nothing.
    Held,
    /// A unit command whose unit is gone: dropped and counted with the id's held ones; the sender
    /// pushes nothing.
    Dropped,
}

/// The gate's rule for one command a sender is about to push (`EngineHost::push_locked`), under
/// `state`, with `settings` and `ends` held by the caller. A unit command or a kind toggle first
/// expires the plates past their reseat deadline (their held commands drop and count), then is held,
/// dropped (its unit is gone) or let through; anything else passes untouched.
pub(crate) fn admit(core: &Core, state: &mut HostState, command: TimedCommand) -> Admit {
    let (unit, kind) = (command.command.unit(), command.command.kind_toggle());
    if unit.is_some() || kind.is_some() {
        let deadline = state.gate_deadline;
        let expired = state.model.expire_reseats(Instant::now(), deadline);
        for exp in expired {
            let n = state.gate.drop_id(exp);
            if n > 0 {
                core.gate_dropped.fetch_add(n, Relaxed);
            }
        }
        // The gate keeps one send order (`unit_host::Gate`): a unit command waits behind
        // its id's held ones and any held kind toggle; a kind toggle behind anything held
        // and every plate of its kind reseating.
        let hold = match (unit, kind) {
            (Some(id), _) => match state.model.unit_gate_status(id) {
                GateStatus::Reseating => true,
                GateStatus::Gone => {
                    let n = state.gate.drop_id(id);
                    core.gate_dropped.fetch_add(n + 1, Relaxed);
                    return Admit::Dropped;
                }
                GateStatus::Seated => state.gate.has(id) || state.gate.holds_kind_toggle(),
            },
            (None, Some(kind)) => !state.gate.is_empty() || state.model.kind_reseating(kind),
            (None, None) => false,
        };
        if hold {
            state.gate.push(command);
            return Admit::Held;
        }
    }
    Admit::Pass
}

/// First engine (no old engine to evict): advance the model's generation to `next`, and restart the
/// reseat clock of every plate still reseating from the last engine there was whose owner has its box
/// back (`Model::restamp_reseats`). A box the last eviction never returned leaked with its engine: no
/// owner can resubmit it, so its plate keeps the deadline it had and fails there.
pub(crate) fn begin_first_engine(core: &Core, next: u64) {
    let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
    let HostState { table, model, .. } = &mut *state;
    model.advance(next);
    model.restamp_reseats(Instant::now(), |id| table.box_returned(id));
}

/// The rebuild handoff, in `rebuild.rs` `swap_engine` with every port held (P2 replaces `evict` with it):
/// read the old engine's chains (`Engine::chain`) and unsent params (`Engine::unsent_unit_params`);
/// begin the model's rebuild at `next` (from then on it ignores the old generation's events, its
/// eviction `Chain` included); `evict` until every row the table says is in this engine or queued is
/// back (else false: the caller leaks the engine); settle each pending op from the boxes (`Evicted` →
/// `Applied`, `Unsent` → `Rebuilt`, a pending removal → `Applied` with its box filed as
/// [`Back::Removed`], a pending move applied to the model's order); a withdrawn seat with no row
/// re-activating (parked) becomes `failed`, no seat. Then, in the section that replaces the ends, the
/// gate becomes: the old engine's unapplied unit commands (`Engine::unapplied_unit_commands`), the old
/// gate, the MIDI queue's (`RebuildHook::rebuild`'s return), in that order.
pub(crate) fn rebuild_handoff(
    core: &Core,
    ports: &mut [MutexGuard<'_, Option<SlotPort>>; SLOT_COUNT],
    old: &mut Engine,
    next: u64,
) -> bool {
    let old_gen = core.engine_gen.load(Acquire);
    let old_chains: [Vec<ChainSeat>; SLOT_COUNT] = std::array::from_fn(|s| old.chain(s).collect());
    let unsent_params: Vec<(UnitId, UnitParam, f64)> = old.unsent_unit_params().collect();

    {
        // Its event ring first, under `ends` (ports → settings → ends → model): a `Seat`, `Chain` or
        // `UnitParam` there is the only copy (the engine no longer owes it), and from `begin_rebuild`
        // on the model ignores this generation. Peeked, not popped (`peek_unit_events`).
        let mut ends = core.ends.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ends) = ends.as_mut() {
            peek_unit_events(&mut state, &mut ends.events, old_gen, &core.chain_protocol_errors);
        }
        state.model.begin_rebuild(next, &old_chains, &unsent_params);
    }

    // Drain any boxes already waiting on the ports before evicting, so the return rings start free.
    let mut returned: Vec<(usize, Returned)> = Vec::new();
    for (slot, port) in ports.iter_mut().enumerate() {
        if let Some(port) = port.as_mut() {
            while let Some(ret) = port.returned_unit() {
                returned.push((slot, ret));
            }
        }
    }

    let mut clean = true;
    loop {
        let ok = catch_unwind(AssertUnwindSafe(|| {
            old.service_slots_idle();
            old.evict_slots();
        }))
        .is_ok();
        if !ok {
            clean = false;
            core.counters.panics.fetch_add(1, Relaxed);
            log::error!("[engine_io] a unit panicked while it was evicted; leaking the old engine");
        }
        let mut back = 0usize;
        for (slot, port) in ports.iter_mut().enumerate() {
            if let Some(port) = port.as_mut() {
                while let Some(ret) = port.returned_unit() {
                    returned.push((slot, ret));
                    back += 1;
                }
            }
        }
        if !clean {
            break;
        }
        let remaining = {
            let state = core.state.lock().unwrap_or_else(|e| e.into_inner());
            state.table.remaining_in_engine(old_gen, &returned)
        };
        if remaining == 0 {
            break;
        }
        if back == 0 {
            log::error!("[engine_io] {remaining} unit(s) did not return during eviction; leaking the old engine");
            clean = false;
            break;
        }
    }

    {
        let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
        let HostState { table, model, .. } = &mut *state;
        model.settle_rebuild(returned, table, Instant::now());
    }

    clean
}

/// While no device runs nothing services the port: the device side does it (`Core::service_slots_if_idle`).
pub(crate) fn service_if_idle(core: &Core) {
    core.service_slots_if_idle();
}

/// Pop the event ring of the engine of generation `gen` into `each`. A lane's `Mix`, a `Transport`, a
/// `Toggled` and a toggle's `Refused` are projected into `settings`, and `Seat`, `Chain` and
/// `UnitParam` into `state` (and never passed to `each`), whose applied exchanges' slot gains go on to
/// `settings` ([`Model::take_levels`]): drained under `settings`, then `ends`, then
/// `state` (the order every taker keeps), so no rebuild's replay lands between the pop and the projection.
pub(crate) fn drain(
    settings: &mut Settings,
    state: &mut HostState,
    events: &mut Consumer<Event>,
    gen: u64,
    protocol_errors: &AtomicU64,
    mut each: impl FnMut(Event),
) {
    while let Ok(event) = events.pop() {
        match event {
            Event::Mix { frame, lane, mix } => _ = settings.mixed(gen, frame, lane, &mix),
            Event::Transport { bpm, meter, .. } => _ = settings.transported(gen, bpm, meter),
            Event::Toggled { toggle, on, .. } => _ = settings.toggled(gen, toggle, on),
            Event::Refused { reason, .. } => settings.refused(gen, reason),
            _ if project_unit_event(state, &event, gen, protocol_errors) => continue,
            _ => {}
        }
        each(event);
    }
    for command in state.model.take_levels() {
        settings.record(&command);
    }
}

/// Project a `Seat`, `Chain` or `UnitParam` of the engine of generation `gen` into `state`'s model
/// (true), or leave any other event (false).
fn project_unit_event(state: &mut HostState, event: &Event, gen: u64, protocol_errors: &AtomicU64) -> bool {
    match *event {
        Event::Seat { slot, unit, op, outcome, .. } => {
            let HostState { table, model, .. } = state;
            model.on_seat(gen, slot, unit, op, outcome, table, protocol_errors);
        }
        Event::Chain { slot, len, seats, .. } => {
            let n = usize::from(len).min(seats.len());
            state.model.on_chain(gen, slot, &seats[..n]);
        }
        Event::UnitParam { unit, param, value, .. } => state.model.on_unit_param(gen, unit, param, value),
        _ => return false,
    }
    true
}

/// A rebuild's, before the model advances: project the `Seat`, `Chain` and `UnitParam` events the ring
/// of generation `gen` holds into the model WITHOUT popping them (the engine no longer owes them; they
/// are the only copy). The ring stays as full as it was, so the old engine's eviction takes no queued
/// port message it would not have taken; the swap's own `drain` still pops every one into settings
/// afterwards, and the model, advanced by then, ignores them.
pub(crate) fn peek_unit_events(state: &mut HostState, events: &mut Consumer<Event>, gen: u64, protocol_errors: &AtomicU64) {
    let Ok(chunk) = events.read_chunk(events.slots()) else { return };
    let (head, tail) = chunk.as_slices();
    for event in head.iter().chain(tail) {
        project_unit_event(state, event, gen, protocol_errors);
    }
    // Dropped uncommitted: the events stay in the ring.
}

/// If no feed drain has run within [`super::chain::STASH_AFTER`], drain the engine's event ring
/// into [`Core::stash`] so `Event::Seat`, `Event::Chain`, and `Event::UnitParam` reach the model
/// even when the feed is stopped. Never runs beside a ticking feed.
pub(crate) fn drain_if_stale(core: &Core) {
    {
        let stash = core.stash.lock().unwrap_or_else(|e| e.into_inner());
        if !stash.is_stale(Instant::now()) {
            return;
        }
    }
    let mut settings = lock_at(&core.settings, LockSite::Settings).unwrap_or_else(|e| e.into_inner());
    let Ok(mut ends) = lock_at(&core.ends, LockSite::Ends) else { return };
    let gen = core.engine_gen.load(Acquire);
    let Some(ends) = ends.as_mut() else { return };
    let mut stash = core.stash.lock().unwrap_or_else(|e| e.into_inner());
    if !stash.is_stale(Instant::now()) {
        return;
    }
    let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
    drain(&mut settings, &mut state, &mut ends.events, gen, &core.chain_protocol_errors, |e| {
        stash.push(gen, e);
    });
    flush_gate_locked(core, &mut settings, ends, &mut state);
}

/// Wait for `op` to leave `Pending`/`Held`; `bound` counts only while the model shows `op`'s slot
/// holding nothing; with `closing` or `return_on_held` set, `Held` (or waiting behind a held op)
/// returns `Ok(OpState::Held)` at once.
pub(crate) fn wait_op_inner(core: &Core, op: Op, bound: Duration, return_on_held: bool) -> Result<OpState, String> {
    let mut unheld = Duration::ZERO;
    let mut last = Instant::now();
    loop {
        service_if_idle(core);
        drain_if_stale(core);
        let now = Instant::now();
        let dt = now.saturating_duration_since(last);
        last = now;
        let closing = core.closing.load(Acquire);
        let (state, slot_held) = {
            let st = core.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.poll(op), st.model.slot_held(usize::from(op.slot())))
        };
        match state {
            OpState::Applied | OpState::Refused(_) | OpState::Rebuilt => return Ok(state),
            OpState::Held => {
                if closing || return_on_held {
                    return Ok(OpState::Held);
                }
            }
            OpState::Pending => {
                if slot_held {
                    if closing || return_on_held {
                        return Ok(OpState::Held);
                    }
                } else {
                    unheld += dt;
                    if unheld >= bound {
                        return Err(format!("slot {}'s op {} did not settle within {} ms", op.slot(), op.n(), bound.as_millis()));
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// One install's handle: its owner (a chain unit's owner thread, or the legacy [`super::SlotHost`])
/// submits, polls and takes its boxes back through it. A clone is the same install.
#[derive(Clone)]
pub struct UnitHost {
    core: Arc<Core>,
    slot: usize,
    id: UnitId,
    install: InstallToken,
}

impl UnitHost {
    pub(crate) fn new(core: Arc<Core>, slot: usize, id: UnitId, install: InstallToken) -> UnitHost {
        UnitHost { core, slot, id, install }
    }

    pub fn id(&self) -> UnitId {
        self.id
    }

    pub fn slot(&self) -> usize {
        self.slot
    }

    pub(crate) fn install_token(&self) -> InstallToken {
        self.install
    }

    /// The engine's terms, read under the port lock; `None` while no engine exists.
    pub fn terms(&self) -> Option<Terms> {
        let port = self.core.ports[self.slot].lock().ok()?;
        port.as_ref()?;
        let rate = self.core.rate.load(Relaxed);
        if rate == 0 {
            return None;
        }
        Some(Terms {
            generation: self.core.engine_gen.load(Acquire),
            rate,
            max_block: self.core.max_block.load(Relaxed) as usize,
        })
    }

    /// The name, role and latency onto the plate.
    pub fn activated(&self, a: Activated) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(row) = state.table.row(self.install) else { return };
        if row.superseded || row.released || row.abandoned {
            return;
        }
        let is_reload = row.is_reload;
        match state.table.staged.get_mut(&self.install) {
            Some(staged) => staged.activated = Some(a),
            None => state.model.set_activated(self.slot, self.id, is_reload, a),
        }
    }

    /// A built-in's params as its build clamped them.
    pub fn committed(&self, params: Params) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(row) = state.table.row(self.install) else { return };
        if row.superseded || row.released || row.abandoned || row.is_reload {
            return;
        }
        match state.table.staged.get_mut(&self.install) {
            Some(staged) => staged.params = Some(params),
            None => state.model.set_committed(self.slot, self.id, params),
        }
    }

    /// Hand `unit`, activated at `terms`, to the engine. The index, `replaces` (a head source over a
    /// seated one; a reload candidate: its own id) and the bypass are the model's (a same-id reseat
    /// sends the model's latest bypass, never a stale one). Index and push happen in one port-locked
    /// section. Stale terms, a full port, a superseded row, closing, or no engine: the box comes back.
    ///
    /// A full port keeps this install's place ([`SubmitError::PortFull`], `Table::port_claims`): while
    /// its owner retries, another push on the slot is refused as a full port when it would take a place
    /// the claim needs (never the shutdown's removals), so a later edit never leaves it without room,
    /// whether or not the add's command still waits.
    ///
    /// A staged install ([`Table::staged`]) passes the same checks of its row and its terms, and its box waits
    /// there for [`EngineHost::exchange`]; the op it answers is the one the exchange sends.
    pub fn submit(&self, unit: Unit, terms: Terms) -> Result<Op, (Unit, SubmitError)> {
        self.submit_inner(unit, terms, None)
    }

    /// [`UnitHost::submit`], sending nothing once `deadline` has passed ([`SubmitError::Late`]): the
    /// deadline is read under the port's lock, where the push happens, so an owner delayed on its way
    /// here (a lock, a box built again) never sends after its caller stopped waiting.
    pub fn submit_before(&self, unit: Unit, terms: Terms, deadline: Instant) -> Result<Op, (Unit, SubmitError)> {
        self.submit_inner(unit, terms, Some(deadline))
    }

    fn submit_inner(&self, unit: Unit, terms: Terms, deadline: Option<Instant>) -> Result<Op, (Unit, SubmitError)> {
        let mut port_guard = self.core.ports[self.slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let res = self.submit_locked(&mut port_guard, &mut state, unit, terms, deadline);
        match &res {
            Err((_, SubmitError::PortFull)) => state.table.claim_port(self.install),
            _ => state.table.release_port_claim(self.install),
        }
        res
    }

    fn submit_locked(
        &self,
        port_guard: &mut Option<SlotPort>,
        state: &mut HostState,
        unit: Unit,
        terms: Terms,
        deadline: Option<Instant>,
    ) -> Result<Op, (Unit, SubmitError)> {
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(self.slot, port);
        }
        if self.core.closing.load(Acquire) {
            return Err((unit, SubmitError::Closing));
        }
        let Some(port) = port_guard.as_mut() else {
            return Err((unit, SubmitError::NoEngine));
        };
        let cur_rate = self.core.rate.load(Relaxed);
        if cur_rate == 0 {
            return Err((unit, SubmitError::NoEngine));
        }
        let cur_terms = Terms {
            generation: self.core.engine_gen.load(Acquire),
            rate: cur_rate,
            max_block: self.core.max_block.load(Relaxed) as usize,
        };
        if cur_terms != terms {
            return Err((unit, SubmitError::Stale));
        }
        let Some(row) = state.table.row(self.install) else {
            return Err((unit, SubmitError::Superseded));
        };
        if row.superseded || row.released || row.abandoned {
            return Err((unit, SubmitError::Superseded));
        }
        if row.leave.is_leaving() {
            return Err((unit, SubmitError::Removing));
        }
        let is_reload = row.is_reload;
        if state.table.staged.contains_key(&self.install) {
            let op = state.model.mint_op(self.install, cur_terms.generation, self.slot);
            if let Some(staged) = state.table.staged.get_mut(&self.install) {
                staged.unit = Some((unit, terms, op));
            }
            return Ok(op);
        }
        if state.model.leaves_by_queued_exchange(self.slot, self.id) {
            return Err((unit, SubmitError::Behind));
        }

        let Some((_, plate)) = state.model.find_plate(self.id) else {
            return Err((unit, SubmitError::Superseded));
        };
        if is_reload {
            if !plate.seated_in_engine || plate.withdrawn || plate.state == PlateState::Leaving {
                if state.table.fail_reload(self.install) {
                    state.model.cancel_reloading(self.slot, self.id);
                }
                return Err((unit, SubmitError::Superseded));
            }
        } else if plate.state == PlateState::Leaving {
            return Err((unit, SubmitError::Removing));
        }
        let bypassed = plate.bypass;
        let is_source = if is_reload {
            plate.reload_activated.as_ref().map_or(plate.source, |a| a.source)
        } else {
            plate.source
        };
        let seated_in_engine = plate.seated_in_engine;
        let withdrawn = plate.withdrawn;
        let was_effect = plate.seated_source == Some(false);
        let applied = plate.applied;

        let (at, replaces) = if is_reload {
            (0, Some(self.id))
        } else if seated_in_engine && withdrawn {
            // A withdrawn seat reseats where it stands, but an install queued ahead that takes that
            // seat (a newer source's `replaces`) ends this unit if the engine applies it: wait for its
            // answer (`Behind`), as an evicted source does, or the reseat would follow it into a slot
            // that no longer holds the seat (whatever is queued behind it, a removal of the newer one
            // included) and sit there with no plate.
            if state.model.seat_taken_by_queued_install(self.slot, self.id) {
                return Err((unit, SubmitError::Behind));
            }
            (0, None)
        } else if is_source {
            // An effect that came back a source with no seat in this engine (a rebuild took it): the
            // engine would refuse its withdrawn seat that role behind another seat, and the empty
            // engine cannot, so the host does, by the plates' order. At the head it may change role.
            if was_effect && state.model.live_plate_ahead(self.slot, self.id, &state.table) {
                return Err((unit, SubmitError::Refused(SeatRefusal::Placement)));
            }
            // An older source retrying after a rebuild never replaces a newer one. Seated, the newer
            // one ended this one. Its install only queued (whatever is queued behind it, its own
            // removal included), the engine can still refuse it, so this one waits for that answer:
            // judged on the queue itself, never on the projected head, which a queued removal empties.
            // An effect back as a source was never the slot's source: a newer one seated refuses it
            // its place, as the engine would behind that head, and ends nothing of it.
            match state.model.newer_source(self.slot, self.id) {
                Some(false) => return Err((unit, SubmitError::Behind)),
                Some(true) if was_effect => return Err((unit, SubmitError::Refused(SeatRefusal::Placement))),
                Some(true) => {
                    if let Some(row) = state.table.row_mut(self.install) {
                        row.superseded = true;
                    }
                    state.model.remove_plate(self.slot, self.id);
                    return Err((unit, SubmitError::Replaced));
                }
                None => {}
            }
            let replaces = state.model.head_source_id(self.slot, Some(self.id));
            let host_add = !applied && state.table.host_adds.contains(&self.install);
            let held = host_add && state.model.source_role_held(self.slot, self.id, &state.table);
            // A host add never replaces the slot's source (D9): its first install, not a reseat of one
            // that applied (that one heads the slot itself). The source is the projected head's, or any
            // live plate whose last applied install seated it a source (`held`): it keeps the role
            // until an install in another role applies or it leaves (`Model::source_role_held`). A
            // reseat as an effect only queued, or a seat out of this engine (a rebuild's eviction, a
            // park), shows no source in the projection, and the engine may still refuse that reseat
            // (its latency, say): this install, queued behind it, would then take the head and the
            // player's source out (`Model::take_older_sources_out_of_engine`).
            if host_add && (replaces.is_some() || held) {
                return Err((unit, SubmitError::SourceTaken));
            }
            (0, replaces)
        } else {
            (state.model.engine_index_for_insert(self.slot, self.id), None)
        };
        // An install that opens a seat in a slot the queued ops leave full is the engine's `Full`,
        // answered here, judged on the projection that gave `at`: sent, it would be counted in the index
        // of every move queued behind it and land that move a seat off once refused. A slot seats a
        // plugin past `MAX_UNITS` plates while its head is a source (`EngineHost::reserve`): the plugin
        // may replace it, its kind known only now. The owner fails the add or parks, as on the engine's.
        if replaces.is_none() && state.model.full_for_new_seat(self.slot, self.id) {
            return Err((unit, SubmitError::Refused(SeatRefusal::Full)));
        }
        // And one that takes the chain past its latency budget is the engine's `Latency`, judged on the
        // same projection by the engine's comparison, for the same reason. Its unit's info (role and
        // latency) is read here once, as the engine reads it (once, at its judge: a field the box
        // holds). Where the engine refuses the install for a reason it judges first (`Placement`: a
        // reload in another role than its seat's, a source behind the head), the engine answers, so
        // the reason the owner reads is the engine's. The owner fails the add or parks, as on the
        // engine's.
        let info = unit.info();
        let max = lf_engine::max_chain_latency(cur_rate);
        let judged = state.model.latency_over_budget(self.slot, self.id, at, replaces, info, max);
        if judged == Some(true) {
            return Err((unit, SubmitError::Refused(SeatRefusal::Latency)));
        }
        // One the engine refuses for an earlier reason counts no latency in the projection: it never
        // seats, so an install behind it is judged without it (should it seat after all, the host
        // under-counts and the engine judges).
        let counted = if judged.is_some() { info.latency.max(0) } else { 0 };

        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err((unit, SubmitError::Late));
        }
        // The port's last free places belong to the installs that found it full first.
        let queued = state.model.queued(self.slot);
        if state.table.port_claimed_ahead(self.slot, Some(self.install), queued) {
            return Err((unit, SubmitError::PortFull));
        }
        if let Err(unit) = port.install_at(self.id, self.install, at, bypassed, replaces, unit) {
            return Err((unit, SubmitError::PortFull));
        }

        // Expire any overdue reseat/withdrawal before clearing the timer so a late submit does not
        // rescue commands that already outlived `GATE_DEADLINE`.
        let deadline = state.gate_deadline;
        let expired = state.model.expire_reseats(Instant::now(), deadline);
        for exp in expired {
            let n = state.gate.drop_id(exp);
            if n > 0 {
                self.core.gate_dropped.fetch_add(n, Relaxed);
            }
        }
        let op = state.model.mint_op(self.install, cur_terms.generation, self.slot);
        state.table.mark_queued(self.install, cur_terms.generation, op.n());
        if let Some((_, plate)) = state.model.find_plate_mut(self.id) {
            // Submitting in time meets the reseat deadline; a submit held past it keeps its gate.
            plate.reseating_since = None;
            if plate.state == PlateState::Failed && !plate.parked {
                // Late submit after GATE_DEADLINE still seats it.
                plate.state = PlateState::Loading;
                plate.error = None;
            }
        }
        state.model.push_install(
            self.slot,
            PendingOp {
                op,
                unit: self.id,
                seat_op: SeatOp::Install,
                state: OpState::Pending,
                kind: PendingKind::Install {
                    token: self.install,
                    is_reload,
                    replaces,
                    at,
                    source: is_source,
                },
            },
            counted,
        );
        Ok(op)
    }

    /// Take the unit out and keep its seat (a restart): its box comes back as [`Back::Withdrawn`].
    /// Only a plugin unit withdraws; a built-in's `SetUnitParam` never races a withdrawal.
    pub fn withdraw(&self) -> Result<Op, SubmitError> {
        let mut port_guard = self.core.ports[self.slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(self.slot, port);
        }
        if self.core.closing.load(Acquire) {
            return Err(SubmitError::Closing);
        }
        let Some(port) = port_guard.as_mut() else {
            return Err(SubmitError::NoEngine);
        };
        let gen = self.core.engine_gen.load(Acquire);
        let Some(row) = state.table.row(self.install) else {
            return Err(SubmitError::Superseded);
        };
        if row.superseded || row.released || row.abandoned {
            return Err(SubmitError::Superseded);
        }
        if row.leave.is_leaving()
            || state
                .model
                .find_plate(self.id)
                .is_some_and(|(_, p)| p.state == PlateState::Leaving)
        {
            return Err(SubmitError::Removing);
        }
        if state.table.has_other_reload_row(self.id, self.install) {
            return Err(SubmitError::Reloading);
        }
        if state.model.leaves_by_queued_exchange(self.slot, self.id) {
            return Err(SubmitError::Behind);
        }
        if row.is_reload || row.in_engine.generation() != Some(gen) {
            return Err(SubmitError::Stale);
        }
        let queued = state.model.queued(self.slot);
        if state.table.port_claimed_ahead(self.slot, Some(self.install), queued) || !port.withdraw(self.id) {
            return Err(SubmitError::PortFull);
        }
        if let Some(row) = state.table.row_mut(self.install) {
            row.in_engine = RowEngineState::Withdrawing { generation: gen };
        }
        let op = state.model.mint_op(self.install, gen, self.slot);
        state.model.push_pending(
            self.slot,
            PendingOp {
                op,
                unit: self.id,
                seat_op: SeatOp::Withdraw,
                state: OpState::Pending,
                kind: PendingKind::Withdraw,
            },
        );
        Ok(op)
    }

    /// Where `op` stands. Idempotent. While `op` has not settled, services the port if no device
    /// runs and drains the engine's event ring when the feed is stale, without sleeping.
    pub fn poll(&self, op: Op) -> OpState {
        let current = {
            let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            state.poll(op)
        };
        if !matches!(current, OpState::Pending | OpState::Held) {
            return current;
        }
        service_if_idle(&self.core);
        drain_if_stale(&self.core);
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.poll(op)
    }

    /// The next box in this row's mailbox; every owner turn.
    pub fn take_back(&self) -> Option<Back> {
        // Reap the port first so any unit the engine returned reaches its row's mailbox immediately.
        let mut port_guard = self.core.ports[self.slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(self.slot, port);
        }
        state.table.row_mut(self.install).and_then(|r| r.mailbox.pop_front())
    }

    /// Whether what ended this install keeps its tone ([`Row::keep_tone`]): its owner
    /// keeps `unit-<id>.tone` instead of retiring it into the slot's file. Read after the terminal
    /// `Back`, which is posted under the same lock as the disposition.
    pub fn keeps_tone(&self) -> bool {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.table.row(self.install).is_some_and(|r| r.keep_tone)
    }

    /// Whether an install of this row has applied in some engine ([`Table::applied`]), told or not.
    pub fn ever_applied(&self) -> bool {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.table.applied.contains(&self.install)
    }

    /// Whether this row's removal is under way and its box not yet delivered ([`Leave::Pending`] or
    /// [`Leave::Settled`]): a stopping owner waits for that box, never for a seated unit's.
    pub fn removal_in_flight(&self) -> bool {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .table
            .row(self.install)
            .is_some_and(|r| matches!(r.leave, Leave::Pending { .. } | Leave::Settled))
    }

    /// Claim the next box in this row's mailbox or a box held in [`Leave::Pending`] during a
    /// pending removal, for a stopping owner's teardown, while preserving the removal reservation.
    pub fn take_back_for_shutdown(&self) -> Option<Back> {
        let mut port_guard = self.core.ports[self.slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(self.slot, port);
        }
        state.table.return_staged(self.install);
        let row = state.table.row_mut(self.install)?;
        if let Some(back) = row.mailbox.pop_front() {
            return Some(back);
        }
        if let Leave::Pending { held } = &mut row.leave {
            return held.take();
        }
        None
    }

    /// The slot holds a held message (the model's state), or this install waits for its exchange.
    pub fn held(&self) -> bool {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.model.slot_held(self.slot) || state.table.staged.contains_key(&self.install)
    }

    /// The plugin asks for a restart: take its staged box back, so it restarts before the exchange and not
    /// under the player's hands after it. False when it is not staged.
    pub fn return_staged(&self) -> bool {
        self.core.state.lock().unwrap_or_else(|e| e.into_inner()).table.return_staged(self.install)
    }

    /// The owner keeps the unit out (a refused reseat): the plate reads `failed` and `parked`, the seat
    /// stays.
    pub fn parked(&self, why: String) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(row) = state.table.row(self.install) else { return };
        if row.superseded || row.released || row.abandoned || row.is_reload || row.leave.is_leaving() {
            return;
        }
        // A parked owner stops retrying: it holds no place on the port.
        state.table.release_port_claim(self.install);
        state.model.mark_parked(self.slot, self.id, why);
    }

    /// No seat: the plate reads `failed`, and the id is free (unless a removal for it is still pending).
    pub fn failed(&self, why: String) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(row) = state.table.row(self.install) else { return };
        if row.superseded || row.released || row.abandoned {
            return;
        }
        let (is_reload, leaving) = (row.is_reload, row.leave.is_leaving());
        state.table.release_port_claim(self.install);
        if is_reload {
            if state.table.fail_reload(self.install) {
                state.model.cancel_reloading(self.slot, self.id);
            }
            return;
        }
        if leaving || state.model.has_pending_remove(self.id) {
            return;
        }
        if let Some(row) = state.table.row_mut(self.install) {
            row.id_freed = true;
        }
        state.model.mark_failed(self.slot, self.id, why);
        drop(state);
        #[cfg(test)]
        id_freed(self.id);
    }

    /// The owner gives up on its unit: its box, if it ever comes, leaks.
    pub fn abandon(&self) {
        let mut port_guard = self.core.ports[self.slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.table.abandon_row(self.install);
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(self.slot, port);
        }
    }

    /// The owner is done: the reservation ends here.
    pub fn release(self) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.table.fail_reload(self.install) {
            state.model.cancel_reloading(self.slot, self.id);
        }
        if let Some((op_n, op_state)) = state.table.release_row(self.install) {
            state.model.record_unowned_settled(op_n, op_state);
        }
        drop(state);
        #[cfg(test)]
        id_freed(self.id);
    }
}

/// [`EngineHost::remove`]'s body under slot `slot`'s port lock and `state` (taken in that order, the
/// port reaped).
fn remove_locked(
    core: &Core,
    port_guard: &mut Option<SlotPort>,
    state: &mut HostState,
    slot: usize,
    id: UnitId,
    keep_tone: bool,
) -> Result<Removal, String> {
    let Some((_, plate)) = state.model.find_plate(id) else {
        return Err(format!("unit {id} not found"));
    };
    if let Some(existing_op) = state.model.pending_remove_op(slot, id) {
        return Ok(Removal::Sent(existing_op));
    }
    let seated_in_engine = plate.seated_in_engine;
    let parked = plate.parked;
    let failed_no_seat = plate.state == PlateState::Failed && !parked && !seated_in_engine;
    let has_pending_install = state.model.has_pending_install(slot, id);
    let owner_token = state.table.active_row_for_id(id).map(|r| r.token);
    // The keep binds to the removal that asked for it, set below where it is accepted and under the same
    // lock as the terminal `Back`, and only on a row no other cause has begun to take: a row already
    // leaving (a player's removal, a replacement whose box came back) keeps its retire. A same-id reload
    // candidate queued ahead of this removal is a row it may end (the candidate's install applies
    // first): it binds there too, before the candidate's box can come back ahead of its promotion.
    let staying = |tok: InstallToken| state.table.row(tok).is_some_and(|r| matches!(r.leave, Leave::Staying));
    let candidate_keep = keep_tone
        .then(|| state.table.live_reload_row_for_id(id))
        .flatten()
        .filter(|&tok| staying(tok));
    let keep_tone = keep_tone && owner_token.is_some_and(staying);

    if failed_no_seat {
        state.model.remove_plate(slot, id);
        if let Some(tok) = owner_token {
            if !state.table.row(tok).is_some_and(|r| r.id_freed || matches!(r.leave, Leave::Done)) {
                if let Some(row) = state.table.row_mut(tok) {
                    row.leave = Leave::Done;
                    row.keep_tone = keep_tone;
                }
                state.table.post_back(tok, Back::Dismissed);
            }
        }
        return Ok(Removal::Plate);
    }

    // Reseating after a rebuild (not yet in the new engine) or no engine running: remove plate
    // at once and notify the owner.
    if (!seated_in_engine && !has_pending_install) || port_guard.is_none() {
        state.model.remove_plate(slot, id);
        if let Some(tok) = owner_token {
            if let Some(row) = state.table.row_mut(tok) {
                if !matches!(row.leave, Leave::Done) {
                    row.keep_tone = keep_tone;
                    let held = match std::mem::replace(&mut row.leave, Leave::Done) {
                        Leave::Pending { held } => held,
                        Leave::Staying | Leave::Settled | Leave::Done => None,
                    };
                    let mut converted = false;
                    if let Some(back) = held {
                        if let Some(unit) = take_nonterminal_unit(back) {
                            row.mailbox.push_back(Back::Removed(unit));
                            converted = true;
                        }
                    }
                    if !converted {
                        for back in &mut row.mailbox {
                            if matches!(back, Back::Evicted { .. } | Back::Withdrawn { .. } | Back::Refused { .. }) {
                                let old = std::mem::replace(back, Back::Dismissed);
                                if let Some(unit) = take_nonterminal_unit(old) {
                                    *back = Back::Removed(unit);
                                    converted = true;
                                    break;
                                }
                            }
                        }
                    }
                    if !converted {
                        row.mailbox.push_back(Back::Dismissed);
                    }
                }
            }
        }
        return Ok(Removal::Plate);
    }

    let port = port_guard.as_mut().expect("checked above");
    // The last free places of this port go to the installs waiting for room (`Table::port_claims`);
    // the unit's own claim never holds its removal back, and none holds the shutdown's, sent once
    // with no retry (every claimant's next submit answers `Closing` and ends its claim).
    let queued = state.model.queued(slot);
    let claimed = !core.closing.load(Acquire) && state.table.port_claimed_ahead(slot, owner_token, queued);
    if claimed || !port.remove(id) {
        return Err(format!("slot {slot}'s port is full"));
    }
    let gen = core.engine_gen.load(Acquire);
    if let Some(tok) = owner_token {
        state.table.begin_remove(tok, gen);
        if keep_tone {
            if let Some(row) = state.table.row_mut(tok) {
                row.keep_tone = true;
            }
        }
    }
    if let Some(row) = candidate_keep.and_then(|tok| state.table.row_mut(tok)) {
        row.keep_tone = true;
    }
    state.model.mark_leaving(slot, id);
    let op = state.model.mint_op(owner_token.unwrap_or(0), gen, slot);
    state.model.push_pending(
        slot,
        PendingOp {
            op,
            unit: id,
            seat_op: SeatOp::Remove,
            state: OpState::Pending,
            kind: PendingKind::Remove { owner_token },
        },
    );
    Ok(Removal::Sent(op))
}

/// Test-only: one-shot hooks by unit id, each called on the owner's thread the first time
/// [`UnitHost::failed`] or [`UnitHost::release`] has let go of the state lock under that id, the
/// points where an owner frees its id. A test holds the owner there while another add takes the id.
#[cfg(test)]
pub(crate) static ON_ID_FREED: std::sync::Mutex<Vec<(UnitId, Arc<dyn Fn() + Send + Sync>)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn id_freed(id: UnitId) {
    let hook = {
        let mut hooks = ON_ID_FREED.lock().unwrap_or_else(|e| e.into_inner());
        hooks.iter().position(|(i, _)| *i == id).map(|pos| hooks.remove(pos).1)
    };
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: called on this thread by `EngineHost::remove` with the removed id the moment the call
    /// lets go of its slot's port lock ([`RemovePortGuard`]), the last host lock it holds: every line of
    /// the call that runs unguarded runs after it. A test holds the caller there while the engine
    /// applies the removal.
    pub(crate) static AFTER_REMOVE_UNLOCKED: std::cell::RefCell<Option<Box<dyn FnMut(UnitId)>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Test-only: called once on this thread by a reservation (`EngineHost::reserve`) right before it
    /// takes `state`, past every check made before that lock. A test marks the host closing there: a
    /// shutdown that begins while the add waits for the lock.
    pub(crate) static BEFORE_RESERVE_STATE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Test-only: called once on this thread by [`EngineHost::exchange`] before it takes its locks, past
    /// every check a recall makes. A test begins a take there.
    pub(crate) static BEFORE_EXCHANGE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only: `EngineHost::remove`'s slot port guard. The state lock is taken under it, so it is
/// released before or with it (a scope's end drops the later guard first); dropping this one, however
/// the call drops it, releases the port lock and then calls [`AFTER_REMOVE_UNLOCKED`].
#[cfg(test)]
struct RemovePortGuard<'a> {
    guard: Option<MutexGuard<'a, Option<SlotPort>>>,
    id: UnitId,
}

#[cfg(test)]
impl std::ops::Deref for RemovePortGuard<'_> {
    type Target = Option<SlotPort>;
    fn deref(&self) -> &Option<SlotPort> {
        self.guard.as_ref().expect("held until drop")
    }
}

#[cfg(test)]
impl std::ops::DerefMut for RemovePortGuard<'_> {
    fn deref_mut(&mut self) -> &mut Option<SlotPort> {
        self.guard.as_mut().expect("held until drop")
    }
}

#[cfg(test)]
impl Drop for RemovePortGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        AFTER_REMOVE_UNLOCKED.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook(self.id);
            }
        });
    }
}

/// Builds a built-in unit at the engine's terms and answers its params as it clamped them: in the app
/// `super::builtins::Builtins` over `lf_engine::units`; a clamping fake in the tests.
pub trait BuiltinFactory: Send + Sync {
    fn build(&self, kind: UnitKind, params: &Params, terms: Terms) -> Result<(Unit, Params), String>;
}

/// Where an add's plate goes: the player's plate index, or a host add's place (D9).
#[derive(Clone, Copy)]
pub(crate) enum At<'a> {
    Index(usize),
    Place(&'a lf_rig::Place),
    /// No plate yet: a recall's install, prepared beside the chain that plays ([`EngineHost::exchange`]).
    Staged,
}

/// What [`EngineHost::host_unit`] reserved.
pub(crate) enum HostMint {
    /// A fresh plate and its install, as [`EngineHost::unit`] makes.
    New(UnitHost),
    /// The model already holds the unit: its plate's install token (`added_by`); nothing reserved.
    Matched(InstallToken),
}

impl EngineHost {
    /// Reserve `id` across both slots and show its plate `loading` at plate index `at`. Refused at
    /// once: 0, reserved, a full chain unless it may replace the head source, the slot or the run held
    /// by the other mode (legacy / chain), closing.
    pub fn unit(&self, slot: usize, id: UnitId, spec: Spec, at: usize, bypassed: bool) -> Result<UnitHost, String> {
        match self.reserve(slot, id, spec, At::Index(at), bypassed)? {
            HostMint::New(unit) => Ok(unit),
            HostMint::Matched(_) => unreachable!("only a host add matches"),
        }
    }

    /// A host add's reservation (the rig's restore, D9): [`EngineHost::unit`] with its plate index
    /// resolved from `place` under `state` ([`Model::host_place`]), after its match, also under `state`
    /// ([`Model::host_match`]): the model already holds the unit (`Matched`, nothing reserved), or
    /// another plate holds the id (refused). Its install never replaces the slot's source
    /// ([`SubmitError::SourceTaken`]).
    pub(crate) fn host_unit(&self, slot: usize, id: UnitId, spec: Spec, place: &lf_rig::Place, bypassed: bool) -> Result<HostMint, String> {
        self.reserve(slot, id, spec, At::Place(place), bypassed)
    }

    /// A recall's reservation ([`At::Staged`]): the id and the install, with no plate.
    pub(crate) fn stage_unit(&self, slot: usize, id: UnitId, spec: Spec, bypassed: bool) -> Result<HostMint, String> {
        self.reserve(slot, id, spec, At::Staged, bypassed)
    }

    /// Whether `id` is prepared and waits for its exchange, or for the engine's answer to it.
    pub(crate) fn staged(&self, id: UnitId) -> bool {
        self.core.state.lock().unwrap_or_else(|e| e.into_inner()).table.staged_for(id).is_some()
    }

    /// The staged units `into`, head first, for `slot`'s whole chain, and `gain` for its level: one message,
    /// which the engine holds while a take runs, applies or refuses whole (`lf_engine::SlotPort::exchange`),
    /// and one operation of the model ([`PendingKind::Exchange`]). Until it applies, the plates, the settings'
    /// gain and what the player does to either are the old chain's. Answers its op and the units that leave
    /// with it, their files kept. Refused here: a unit that is gone, or plays another role than the one named
    /// for it. `None`: one is not ready at the engine's terms (its owner activates it again) or the port has
    /// no place; nothing changed, ask again.
    pub(crate) fn exchange(&self, slot: usize, into: &[(UnitId, Option<bool>)], gain: f32) -> Result<Option<(Op, Vec<UnitId>)>, String> {
        #[cfg(test)]
        if let Some(hook) = BEFORE_EXCHANGE.with(|h| h.borrow_mut().take()) {
            hook();
        }
        let mut port_guard = self.core.ports[slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let HostState { table, model, .. } = &mut *state;
        if self.core.closing.load(Acquire) {
            return Err("the host is closing".to_string());
        }
        let Some(port) = port_guard.as_mut() else { return Ok(None) };
        table.reap_port_with_model(slot, port, model);
        let now = Terms {
            generation: self.core.engine_gen.load(Acquire),
            rate: self.core.rate.load(Relaxed),
            max_block: self.core.max_block.load(Relaxed) as usize,
        };
        let mut arrivals = Vec::new();
        for &(id, role) in into {
            let token = table.staged_for(id).ok_or_else(|| format!("unit {id} did not stay loaded"))?;
            let Staged { activated, unit, .. } = &table.staged[&token];
            let Some((unit, terms, op)) = unit else { return Ok(None) };
            if *terms != now {
                table.return_staged(token);
                return Ok(None);
            }
            let source = unit.info().source;
            if role.is_some_and(|role| role != source) {
                return Err(format!("{} no longer works the same way.", activated.as_ref().map_or("A plugin", |a| &a.name)));
            }
            arrivals.push(Arrival { id, op: *op, source });
        }
        if table.port_claimed_ahead(slot, None, model.queued(slot)) {
            return Ok(None);
        }
        let mut units = Vec::new();
        for &Arrival { id, op, .. } in &arrivals {
            let Some(staged) = table.staged.get_mut(&op.install()) else { continue };
            units.extend(staged.unit.take().map(|(unit, ..)| Incoming { id, token: op.install(), bypassed: staged.bypassed, unit }));
        }
        if let Err(back) = port.exchange(units, gain) {
            for (arrival, incoming) in arrivals.iter().zip(back) {
                if let Some(staged) = table.staged.get_mut(&incoming.token) {
                    staged.unit = Some((incoming.unit, now, arrival.op));
                }
            }
            return Ok(None);
        }
        let out = model.plate_ids(slot);
        table.keep_tones(&out, true);
        for arrival in &arrivals {
            table.mark_queued(arrival.op.install(), now.generation, arrival.op.n());
        }
        let op = model.mint_op(0, now.generation, slot);
        model.push_pending(
            slot,
            PendingOp {
                op,
                unit: arrivals.first().map_or(0, |a| a.id),
                seat_op: SeatOp::Exchange,
                state: OpState::Pending,
                kind: PendingKind::Exchange { into: arrivals, out: out.clone(), gain },
            },
        );
        Ok(Some((op, out)))
    }

    fn reserve(&self, slot: usize, id: UnitId, spec: Spec, at: At<'_>, bypassed: bool) -> Result<HostMint, String> {
        if slot >= SLOT_COUNT {
            return Err(format!("no slot {slot}"));
        }
        if id == 0 {
            return Err("unit id 0 is invalid".to_string());
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_RESERVE_STATE.with(|h| h.borrow_mut().take()) {
            hook();
        }
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        // Read under `state`: the shutdown marks the host closing before it takes `state` for the units
        // it removes (`Chains::unload_all`), so a reservation either lands ahead of that (its plate is
        // removed with the rest) or sees closing and reserves nothing, an add that waited here for the
        // lock while the shutdown began included.
        if self.core.closing.load(Acquire) {
            return Err("the host is closing".to_string());
        }
        let is_legacy = matches!(spec, Spec::Legacy);
        if is_legacy {
            if state.table.has_any_chain() || state.model.has_non_legacy_plate() {
                return Err("chain units are active in this run".to_string());
            }
        } else if state.table.has_any_legacy() || state.model.has_legacy_plate() {
            return Err("legacy plugin slots are active in this run".to_string());
        }
        if let At::Place(_) = at {
            match state.model.host_match(slot, id, &spec) {
                Some(Ok(token)) => return Ok(HostMint::Matched(token)),
                Some(Err(why)) => return Err(why),
                None => {}
            }
        }
        if state.table.is_id_reserved(id) || state.model.has_live_plate(id) || state.model.has_pending_remove(id) {
            return Err(format!("unit id {id} is already reserved"));
        }
        let staged = matches!(at, At::Staged);
        if !is_legacy && !staged && state.model.active_seat_count(slot) >= MAX_UNITS {
            let may_replace_source = state.model.has_head_source_plate(slot)
                && matches!(spec, Spec::Plugin(_) | Spec::Builtin { kind: UnitKind::Synth, .. });
            if !may_replace_source {
                return Err(format!("slot {slot} seats no more units"));
            }
        }
        // Any gate entries still queued for `id` belong to a unit that is gone (e.g. an immediate
        // removal after a rebuild): drop and count them before reserving the id again.
        let dropped = state.gate.drop_id(id);
        if dropped > 0 {
            self.core.gate_dropped.fetch_add(dropped, Relaxed);
        }
        let token = state.table.mint_token();
        let at = match at {
            At::Index(at) => at,
            At::Place(place) => {
                state.table.host_adds.insert(token);
                state.model.host_place(slot, id, place)
            }
            At::Staged => 0,
        };
        if staged {
            state.table.staged.insert(token, Staged { bypassed, ..Default::default() });
        } else {
            state.model.add_plate(slot, id, &spec, at, bypassed, token);
        }
        state.table.insert(Row {
            token,
            id,
            slot,
            spec,
            is_reload: false,
            superseded: false,
            abandoned: false,
            released: false,
            id_freed: false,
            leave: Leave::Staying,
            in_engine: RowEngineState::Out,
            install_op: None,
            mailbox: VecDeque::new(),
            settled: BTreeMap::new(),
            last_remove_settled: None,
            legacy_owner: 0,
            keep_tone: false,
        });
        Ok(HostMint::New(UnitHost::new(self.core.clone(), slot, id, token)))
    }

    /// A reload candidate under a reserved id: a second row; the plate reads `reloading`. While it
    /// stands, the seated row's `withdraw` returns [`SubmitError::Reloading`].
    pub fn reload_unit(&self, id: UnitId, plugin: PluginRef) -> Result<UnitHost, String> {
        if self.core.closing.load(Acquire) {
            return Err("the host is closing".to_string());
        }
        let gen = self.core.engine_gen.load(Acquire);
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((slot, plate)) = state.model.find_plate(id) else {
            return Err(format!("unit {id} not found"));
        };
        if plate.legacy || plate.kind != UnitKind::Plugin {
            return Err(format!("unit {id} is not a plugin unit"));
        }
        if !plate.seated_in_engine || plate.withdrawn || plate.state != PlateState::Seated {
            return Err(format!("unit {id} is not seated"));
        }
        if plate.reloading || state.table.has_reload_row(id) {
            return Err(format!("unit {id} is already reloading"));
        }
        let Some(active) = state.table.active_row_for_id(id) else {
            return Err(format!("unit {id} is not seated"));
        };
        if active.in_engine != (RowEngineState::Seated { generation: gen }) || active.leave.is_leaving() {
            return Err(format!("unit {id} is not seated"));
        }
        let predecessor = active.token;
        let token = state.table.mint_token();
        state.model.mark_reloading(slot, id, plugin.clone());
        state.table.set_reload_predecessor(token, predecessor);
        state.table.insert(Row {
            token,
            id,
            slot,
            spec: Spec::Plugin(plugin),
            is_reload: true,
            superseded: false,
            abandoned: false,
            released: false,
            id_freed: false,
            leave: Leave::Staying,
            in_engine: RowEngineState::Out,
            install_op: None,
            mailbox: VecDeque::new(),
            settled: BTreeMap::new(),
            last_remove_settled: None,
            legacy_owner: 0,
            keep_tone: false,
        });
        Ok(UnitHost::new(self.core.clone(), slot, id, token))
    }

    /// Remove `id`: a failed add's plate goes at once ([`Removal::Plate`]); otherwise the removal is
    /// sent, and the plate leaves at its `Applied`. Its owner retires the unit's tone into the slot's file.
    pub fn remove_unit(&self, id: UnitId) -> Result<Removal, String> {
        self.remove(id, false)
    }

    /// [`EngineHost::remove_unit`] for a unit that comes back under its id: the host's shutdown's
    /// (`Chains::unload_all`; the next launch restores it). When this removal is the one that ends the unit, its owner keeps
    /// `unit-<id>.tone` where it is ([`UnitHost::keeps_tone`]), so it finds its own tone. A unit already leaving
    /// (the player's removal, a source replacement returned or queued ahead of this removal) retires as
    /// before, and so does one whose removal the port refuses: a unit the device's close then evicts
    /// keeps its file anyway (`Row::keep_tone`).
    pub fn remove_unit_keeping_tone(&self, id: UnitId) -> Result<Removal, String> {
        self.remove(id, true)
    }

    fn remove(&self, id: UnitId, keep_tone: bool) -> Result<Removal, String> {
        let slot = {
            let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(staged) = state.table.staged_for(id) {
                state.table.unstage(staged, keep_tone);
                return Ok(Removal::Plate);
            }
            state
                .model
                .find_plate(id)
                .map(|(s, _)| s)
                .ok_or_else(|| format!("unit {id} not found"))?
        };
        let port_guard = self.core.ports[slot].lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        let port_guard = RemovePortGuard { guard: Some(port_guard), id };
        let mut port_guard = port_guard;
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(slot, port);
        }
        remove_locked(&self.core, &mut port_guard, &mut state, slot, id, keep_tone)
    }

    /// `to`: a plate index, translated to the engine's index as the op is pushed.
    pub fn move_unit(&self, id: UnitId, to: usize) -> Result<Op, String> {
        let slot = {
            let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .model
                .find_plate(id)
                .map(|(s, _)| s)
                .ok_or_else(|| format!("unit {id} not found"))?
        };
        let mut port_guard = self.core.ports[slot].lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port_guard.as_mut() {
            state.reap_port(slot, port);
        }
        let Some(port) = port_guard.as_mut() else {
            return Err("no audio device is open".to_string());
        };
        let (to_plate, to_engine) = state.model.translate_move(slot, id, to)?;
        let queued = state.model.queued(slot);
        if state.table.port_claimed_ahead(slot, None, queued) || !port.move_to(id, to_engine) {
            return Err(format!("slot {slot}'s port is full"));
        }
        let gen = self.core.engine_gen.load(Acquire);
        // Moves mint with token 0 so their settled outcomes live in the unowned store instead of
        // growing `Row::settled` unboundedly over the unit's lifetime.
        let op = state.model.mint_op(0, gen, slot);
        state.model.push_pending(
            slot,
            PendingOp {
                op,
                unit: id,
                seat_op: SeatOp::Move,
                state: OpState::Pending,
                kind: PendingKind::Move { to_plate, to_engine },
            },
        );
        Ok(op)
    }

    /// Block until `op` leaves `Pending`/`Held`; `bound` counts only while the model shows the slot
    /// holding nothing; with closing set, `Held` returns at once. Drains for itself when the feed is
    /// stale (the stash).
    pub fn wait_op(&self, op: Op, bound: Duration) -> Result<OpState, String> {
        wait_op_inner(&self.core, op, bound, false)
    }

    /// The feed: frame `seq` carried the model's revision `rev`.
    pub fn chain_told(&self, rev: u64, seq: u64) {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.model.chain_told(rev, seq);
    }

    /// The seq of the first frame that told `id`'s plate: a reload's `since` is checked against it.
    pub fn told(&self, id: UnitId) -> Option<u64> {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.model.told(id)
    }

    /// The app is closing: a wait that meets `Held` stops at once.
    pub fn set_closing(&self) {
        self.core.closing.store(true, Release);
    }
}
