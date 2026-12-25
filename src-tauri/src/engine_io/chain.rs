//! OWNS: the model of the slots' chains (E2, `docs/unit-contract.md` §2): each slot's plates as the
//! engine applied them, the pending ops per slot, the revision the feed tells the UI, and the wire's
//! shapes of it ([`ChainState`], [`UnitState`], [`UnitSpec`]). The UI draws the chain from the feed's
//! `chains` alone (invariant 3). The table and the handles are `unit_host.rs`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lf_engine::grid::Frame;
use lf_engine::{
    ChainSeat, Command, Event, InstallToken, Left, Returned, SeatOp, SeatOutcome, UnitId, UnitInfo,
    UnitKind, UnitParam, SLOT_COUNT,
};
use super::unit_host::{Activated, Op, OpState, Params, Spec, Table};

#[path = "chain_wire.rs"]
mod wire_types;
pub use wire_types::{ChainState, PlateState, UnitSpec, UnitState, WireParams};
pub(crate) use wire_types::PluginRef;

/// Bound on settled op outcomes kept for ops without a live row (e.g. a `Remove` op whose owner
/// already called `release`, or a rowless test op). Live rows keep all their own outcomes until release.
const MAX_UNOWNED_SETTLED_OPS: usize = 256;
/// Minimum age on the model's clock before an unowned settled outcome may be evicted past
/// [`MAX_UNOWNED_SETTLED_OPS`]. Every `wait_op` caller is bounded well below this.
pub(crate) const UNOWNED_KEEP: Duration = Duration::from_secs(60);

/// Where a unit stands for the command gate ([`super::unit_host::Gate`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GateStatus {
    Seated,
    Reseating,
    Gone,
}

/// One plate in a slot's chain model. Legacy rows (`legacy == true`) participate in index arithmetic
/// and never appear in `ChainState`.
#[derive(Clone, Debug)]
pub(crate) struct Plate {
    pub(crate) id: UnitId,
    pub(crate) legacy: bool,
    pub(crate) kind: UnitKind,
    pub(crate) plugin: Option<PluginRef>,
    pub(crate) params: Option<Params>,
    pub(crate) bypass: bool,
    pub(crate) source: bool,
    pub(crate) name: String,
    pub(crate) latency: Frame,
    pub(crate) state: PlateState,
    pub(crate) error: Option<String>,
    pub(crate) parked: bool,
    pub(crate) held: bool,
    pub(crate) reloading: bool,
    /// True while the current engine generation has a seat for this id (withdrawn/parked included;
    /// leaving/failed-add/unsubmitted excluded).
    pub(crate) seated_in_engine: bool,
    /// True while the seat in the current engine is withdrawn (restart or parked).
    pub(crate) withdrawn: bool,
    /// Set at a rebuild while this unit has not yet reseated in the new engine (bounds `GATE_DEADLINE`).
    pub(crate) reseating_since: Option<Instant>,
    /// Model revision when this plate was added; used with `chain_told` to set `told_seq`.
    pub(crate) added_rev: u64,
    /// The first feed frame `seq` that carried this plate (`EngineHost::told`, reload's `since`).
    pub(crate) told_seq: Option<u64>,
    /// The role its last applied install seated it in (`Some(true)`: a source); `None` before any.
    /// An effect that comes back a source behind another seat is refused its place
    /// (`UnitHost::submit`), and never counts as an older source for a newer one to end.
    pub(crate) seated_source: Option<bool>,
    /// Reload candidate's pending plugin ref and activation info until its install applies.
    pub(crate) reload_plugin: Option<PluginRef>,
    pub(crate) reload_activated: Option<Activated>,
    /// The install token `EngineHost::unit` minted for the add that created this plate. A plate is
    /// created per add, so a reused id has a new token: the rig record never carries a fact of one
    /// unit over to the next under the same id (`lf_rig::PlateView::added_by`).
    pub(crate) added_by: InstallToken,
    /// Set at the plate's first applied install, in both places an install applies (`on_seat`'s
    /// `Applied`, a rebuild's settle), and never cleared: a reload, a rebuild, a withdrawal or a park
    /// keeps it. The rig record holds a unit only once it applied (`lf_rig::project`, D4).
    pub(crate) applied: bool,
    /// What this plate's seat in the current engine sums to its chain's latency: its last applied
    /// install's unit's (`UnitInfo::latency`, as the engine reads it), or the engine's `Chain` (a
    /// withdrawn seat keeps its last). Not `latency`, which an activation overwrites before its reseat
    /// applies; the host judges the engine's `Latency` at submit on this ([`Model::latency_over_budget`]).
    pub(crate) engine_latency: Frame,
}

impl Plate {
    fn to_unit_state(&self) -> UnitState {
        UnitState {
            id: self.id,
            kind: self.kind,
            plugin: self.plugin.clone(),
            params: self.params.clone().map(WireParams),
            bypass: self.bypass,
            source: self.source,
            name: self.name.clone(),
            latency: self.latency,
            state: self.state,
            error: self.error.clone(),
            parked: self.parked,
            held: self.held,
            reloading: self.reloading,
        }
    }

    /// An install applied: its seat in the engine, whose unit sums `latency` to the chain's.
    fn seat(&mut self, latency: Frame) {
        self.seated_in_engine = true;
        self.engine_latency = latency;
        self.applied = true;
        self.seated_source = Some(self.source);
        self.withdrawn = false;
        self.parked = false;
        self.held = false;
        self.error = None;
        self.reseating_since = None;
    }

    fn is_failed_add(&self) -> bool {
        self.state == PlateState::Failed && !self.parked && !self.seated_in_engine && self.reseating_since.is_none()
    }
}

/// What a pending port message represents so its `Event::Seat` (or rebuild handoff) settles it cleanly.
#[derive(Clone, Debug)]
pub(crate) enum PendingKind {
    Install {
        token: InstallToken,
        is_reload: bool,
        replaces: Option<UnitId>,
        at: usize,
        source: bool,
    },
    Remove {
        owner_token: Option<InstallToken>,
    },
    Withdraw,
    Move {
        to_plate: PlateTarget,
        to_engine: usize,
    },
    /// A recall's exchange ([`super::unit_host::EngineHost::exchange`]): the plates `out`, the slot's whole
    /// chain, for `into`, head first, and the slot's gain with them. Nothing of it shows before it applies:
    /// `into` has no plates yet, and a refusal leaves the chain as it is.
    Exchange {
        into: Vec<Arrival>,
        out: Vec<UnitId>,
        gain: f32,
    },
}

/// One unit an exchange brings: the op names its install, and is the one its owner polls.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Arrival {
    pub(crate) id: UnitId,
    pub(crate) op: Op,
    pub(crate) source: bool,
}

/// Where a queued move puts its plate: behind the plates it was asked to follow, not at an index. Until
/// it applies, the plate list it is replayed against changes under it (a queued removal ahead of it
/// lands, a queued move ahead of it applies, a reseating plate's removal takes that plate at once), and
/// an index would then point a plate off; the plates it follows stay the ones the player asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlateTarget {
    /// The plates ahead of the moved one, in the order the queued ops leave them.
    ahead: Vec<UnitId>,
}

impl PlateTarget {
    /// The index in `rest` (a plate order without the moved unit) right behind the last plate of `ahead`
    /// still there; the head if none is (every plate it followed has left). A source in `ahead` whose
    /// plate is not at the head yet (`unplaced`: its install never applied, so its plate stands where
    /// its add put it) names no place: it will head the chain wherever that plate stands, and a move
    /// queued behind its install may apply without it (a rebuild cut the install, the engine refused
    /// it). And no plate goes ahead of a source that is there (`placed`).
    fn index_in(&self, rest: &[UnitId], placed: &BTreeSet<UnitId>, unplaced: &BTreeSet<UnitId>) -> usize {
        let behind = self.ahead.iter().rev().filter(|a| !unplaced.contains(a)).find_map(|a| rest.iter().position(|x| x == a));
        let source = rest.iter().rposition(|x| placed.contains(x));
        behind.max(source).map_or(0, |i| i + 1)
    }
}

/// How an op is replayed on an [`Order`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replay {
    /// As the engine applies it, by the index it was sent with: the seats take the engine's order and
    /// the plates that hold them follow it. That index was counted on the plates as the queue stood
    /// when the op was pushed, so the two agree unless the engine refused an install counted ahead of
    /// it; then the engine's order is the one heard (invariant 3).
    Engine,
    /// By its plates alone, at a rebuild: the old engine's order ends with it and every unit reseats by
    /// its plate, so an index that counted an install the handoff cut is not replayed.
    Plates,
}

/// A slot's order, the one place its arithmetic is replayed: the plates as the row holds them, and the
/// engine's seats. The rule both keep: **the engine's chain is the plate order, cut to the plates that
/// hold a seat**, so the index of anything sent to the engine is the count of seat-holding plates ahead
/// of its plate once every op queued ahead of it has applied ([`SlotModel::projected`]). A source's seat
/// is the engine's head whatever index its add named, so its plate goes to the head of the plates when
/// its install applies (`docs/unit-contract.md` §4), in the projection from the moment that install is
/// queued; an effect's plate is placed when it is added and a move puts one behind the plates it follows
/// ([`PlateTarget`]). Each applied op is replayed here ([`Order::apply`]): by [`Model::on_seat`] as its
/// answer drains, by [`Model::settle_rebuild`] at a handoff, and for every queued op by the projection.
#[derive(Clone, Debug)]
struct Order {
    /// The plates, in plate order.
    plates: Vec<UnitId>,
    /// The engine's seats, head first, each with its role (a source).
    seats: Vec<(UnitId, bool)>,
    /// The sources whose plate is at the head: each seated as one by its last applied install.
    placed: BTreeSet<UnitId>,
    /// The sources whose install never applied: each plate still where its add put it.
    unplaced: BTreeSet<UnitId>,
    /// What each seat sums to the chain's latency (a seat not named here: 0). Only `seats` says which
    /// seats there are; an entry of a seat gone is never read.
    latency: BTreeMap<UnitId, Frame>,
}

impl Order {
    fn seat(&self, id: UnitId) -> Option<usize> {
        self.seats.iter().position(|&(x, _)| x == id)
    }

    fn has_seat(&self, id: UnitId) -> bool {
        self.seat(id).is_some()
    }

    /// What seat `id` sums to the chain's latency.
    fn seat_latency(&self, id: UnitId) -> Frame {
        self.latency.get(&id).copied().unwrap_or(0)
    }

    /// The plates of `plates` that hold a seat: an engine index.
    fn seats_among(&self, plates: &[UnitId]) -> usize {
        plates.iter().filter(|&&x| self.has_seat(x)).count()
    }

    /// The plates without `id`'s.
    fn rest(&self, id: UnitId) -> Vec<UnitId> {
        self.plates.iter().copied().filter(|&x| x != id).collect()
    }

    /// Where `to_plate` puts `id`: its index among the other plates and among the other seats.
    fn target(&self, id: UnitId, to_plate: &PlateTarget) -> (usize, usize) {
        let rest = self.rest(id);
        let at = to_plate.index_in(&rest, &self.placed, &self.unplaced);
        (at, self.seats_among(&rest[..at]))
    }

    /// A plate that left outside the op replayed (an older source a newer one's install ended).
    fn drop_plate(&mut self, id: UnitId) {
        self.plates.retain(|&x| x != id);
    }

    /// Replay one op that applies. The seats first, as `Rack::judge` and `Rack::apply` place them
    /// (`lf_engine::slots`): an install in the seat it replaces or holds, else a source at the head and
    /// an effect at its index; a move to its index among the others. Then the plates by the rule
    /// ([`Order`]), and the two brought together as `replay` says.
    fn apply(&mut self, unit: UnitId, kind: &PendingKind, replay: Replay) {
        match kind {
            PendingKind::Install { is_reload, replaces, at, source, .. } => {
                match (replaces.and_then(|old| self.seat(old)), self.seat(unit)) {
                    (Some(k), _) => self.seats[k] = (unit, *source),
                    (None, Some(k)) => self.seats[k].1 = *source,
                    (None, None) if *source => self.seats.insert(0, (unit, true)),
                    (None, None) => self.seats.insert((*at).min(self.seats.len()), (unit, false)),
                }
                // A reload keeps its seat and its role (the engine refuses one that changes it): no
                // plate moves.
                if !*is_reload {
                    if let Some(old) = replaces.filter(|&old| old != unit) {
                        self.drop_plate(old);
                        self.placed.remove(&old);
                    }
                    self.unplaced.remove(&unit);
                    if *source {
                        if let Some(pos) = self.plates.iter().position(|&x| x == unit) {
                            self.plates.remove(pos);
                            self.plates.insert(0, unit);
                        }
                        self.placed.insert(unit);
                    } else {
                        self.placed.remove(&unit);
                    }
                }
            }
            PendingKind::Remove { .. } => {
                self.seats.retain(|&(x, _)| x != unit);
                self.drop_plate(unit);
            }
            PendingKind::Withdraw => {}
            PendingKind::Move { to_plate, to_engine } => {
                if let Some(k) = self.seat(unit) {
                    let seat = self.seats.remove(k);
                    self.seats.insert((*to_engine).min(self.seats.len()), seat);
                }
                if self.plates.contains(&unit) {
                    let (at, _) = self.target(unit, to_plate);
                    self.drop_plate(unit);
                    self.plates.insert(at, unit);
                }
            }
            PendingKind::Exchange { into, out, .. } => {
                self.seats = into.iter().map(|u| (u.id, u.source)).collect();
                self.plates.retain(|x| !out.contains(x));
                self.plates.splice(0..0, into.iter().map(|u| u.id));
                self.placed.extend(into.iter().filter(|u| u.source).map(|u| u.id));
            }
        }
        match replay {
            Replay::Engine => self.follow_seats(),
            Replay::Plates => {
                let plates = &self.plates;
                self.seats.sort_by_key(|&(id, _)| plates.iter().position(|&x| x == id));
            }
        }
    }

    /// The plates that hold a seat take the seats' order, in the places those plates stand in; every
    /// other plate (one reseating, parked, failed or still loading) stays where it is.
    fn follow_seats(&mut self) {
        let seated: Vec<UnitId> = self.seats.iter().map(|&(id, _)| id).filter(|id| self.plates.contains(id)).collect();
        let mut next = seated.iter();
        for plate in self.plates.iter_mut().filter(|x| seated.contains(x)) {
            if let Some(&id) = next.next() {
                *plate = id;
            }
        }
    }
}

/// One in-flight port message in push order for a slot.
#[derive(Clone, Debug)]
pub(crate) struct PendingOp {
    pub(crate) op: Op,
    pub(crate) unit: UnitId,
    pub(crate) seat_op: SeatOp,
    pub(crate) state: OpState,
    pub(crate) kind: PendingKind,
}

#[derive(Default)]
struct SlotModel {
    plates: Vec<Plate>,
    pending: VecDeque<PendingOp>,
    /// Each queued install's unit's latency (`UnitInfo::latency`, never under 0, as the engine reads
    /// it), by its op's number ([`Model::push_install`]); taken when that op settles. An install pushed
    /// without one (the legacy slot host's) counts 0 until the engine's `Chain` tells its seat's.
    latencies: BTreeMap<u64, Frame>,
}

impl SlotModel {
    fn find(&self, id: UnitId) -> Option<usize> {
        self.plates.iter().position(|p| p.id == id)
    }

    fn held(&self) -> bool {
        self.pending.iter().any(|p| p.state == OpState::Held)
    }

    fn chain_held(&self) -> bool {
        let chain = |p: &PendingOp| matches!(p.kind, PendingKind::Exchange { .. }) || self.find(p.unit).is_some_and(|i| !self.plates[i].legacy);
        self.pending.iter().any(|p| p.state == OpState::Held && chain(p))
    }

    /// The slot's order as it stands: the plates, and the seats the model knows this engine to hold.
    fn order(&self) -> Order {
        let ids = |keep: fn(&Plate) -> bool| self.plates.iter().filter(move |&p| keep(p)).map(|p| p.id);
        Order {
            plates: ids(|_| true).collect(),
            seats: self.plates.iter().filter(|p| p.seated_in_engine).map(|p| (p.id, p.source)).collect(),
            placed: ids(|p| p.seated_source == Some(true)).collect(),
            unplaced: ids(|p| p.seated_source.is_none() && p.source).collect(),
            latency: self.plates.iter().filter(|p| p.seated_in_engine).map(|p| (p.id, p.engine_latency)).collect(),
        }
    }

    /// The slot's order once every queued op has applied, each replayed as the engine will apply it
    /// ([`Order::apply`]). A move of a unit the engine will seat nothing of is refused there (`Unknown`).
    fn projected(&self) -> Order {
        let mut order = self.order();
        for p in &self.pending {
            if matches!(p.kind, PendingKind::Move { .. }) && !order.has_seat(p.unit) {
                continue;
            }
            order.apply(p.unit, &p.kind, Replay::Engine);
            if matches!(p.kind, PendingKind::Install { .. }) {
                order.latency.insert(p.unit, self.latencies.get(&p.op.n()).copied().unwrap_or(0));
            }
        }
        order
    }

    /// Put the plates in `order` (a plate it does not name behind them, as it stood). Whether a chain
    /// plate (not legacy) moved.
    fn arrange(&mut self, order: &[UnitId]) -> bool {
        let before: Vec<UnitId> = self.plates.iter().map(|p| p.id).collect();
        self.plates.sort_by_key(|p| order.iter().position(|&x| x == p.id).unwrap_or(usize::MAX));
        self.plates.iter().zip(&before).any(|(p, &was)| p.id != was && !p.legacy)
    }

    fn retarget_pending_remove(&mut self, id: UnitId, new_owner: InstallToken) -> bool {
        let mut updated = false;
        for p in &mut self.pending {
            if p.unit == id {
                if let PendingKind::Remove { owner_token } = &mut p.kind {
                    *owner_token = Some(new_owner);
                    updated = true;
                }
            }
        }
        updated
    }

}

/// The model: per slot, its plates in plate order and its pending ops, and the revision `chains`
/// carries. P2 builds it into `Core`.
///
/// - Lock order: ports → settings → ends → model; nothing is taken under the model. `drain` (`mod.rs`)
///   gains the model and projects `Seat`, `Chain` and `UnitParam` there.
/// - Per slot the pending ops are kept in push order; a `Seat` pops the head (`Waiting` marks it held,
///   its second answer settles it). A `Seat` whose unit or op differs from the head is a counted
///   protocol error, logged.
/// - From `begin_rebuild` on it ignores the old generation's events (its eviction `Chain` included).
/// - Legacy rows are in its index arithmetic and never in `chains`.
pub(crate) struct Model {
    pub(crate) generation: u64,
    pub(crate) rev: u64,
    next_op: u64,
    slots: [SlotModel; SLOT_COUNT],
    /// Settled outcomes for ops with no live row (a `Remove` whose owner already released, moves, or rowless test ops).
    settled_unowned: VecDeque<(u64, OpState, Instant)>,
    /// Each slot's gain that an exchange brought and the settings have not taken yet ([`Model::take_levels`]).
    levels: [Option<f32>; SLOT_COUNT],
    cached_rev: u64,
    cached_chains: Arc<[ChainState; SLOT_COUNT]>,
    /// The last snapshot of the generation before `generation`, frozen as the model advanced: the feed
    /// gets it while the swap has not yet published the new generation ([`Model::snapshot_for`]).
    outgoing: ChainRev,
    /// Controllable test clock for `reseating_since` and `expire_reseats`.
    #[cfg(test)]
    clock: Option<Instant>,
}

impl Model {
    pub(crate) fn new() -> Model {
        let empty = Arc::new(std::array::from_fn(|_| ChainState {
            units: Vec::new(),
            latency: 0,
            held: false,
        }));
        Model {
            generation: 0,
            rev: 0,
            next_op: 1,
            slots: std::array::from_fn(|_| SlotModel::default()),
            settled_unowned: VecDeque::new(),
            levels: [None; SLOT_COUNT],
            cached_rev: 0,
            outgoing: ChainRev { generation: 0, rev: 0, chains: empty.clone() },
            cached_chains: empty,
            #[cfg(test)]
            clock: None,
        }
    }

    fn now(&self, wall: Instant) -> Instant {
        #[cfg(test)]
        if let Some(t) = self.clock {
            return t;
        }
        wall
    }

    #[cfg(test)]
    pub(crate) fn set_clock(&mut self, now: Instant) {
        self.clock = Some(now);
    }

    #[cfg(test)]
    pub(crate) fn advance_clock(&mut self, by: Duration) {
        let base = self.clock.unwrap_or_else(Instant::now);
        self.clock = Some(base + by);
    }

    fn bump_rev(&mut self) {
        self.rev += 1;
    }

    fn record_settled(&mut self, table: &mut Table, op: Op, state: OpState) {
        if !table.record_settled(op, state) {
            self.record_unowned_settled(op.n(), state);
        }
    }

    pub(crate) fn record_unowned_settled(&mut self, op_n: u64, state: OpState) {
        let now = self.now(Instant::now());
        if let Some((_, existing, at)) = self.settled_unowned.iter_mut().find(|(n, _, _)| *n == op_n) {
            *existing = state;
            *at = now;
            return;
        }
        while self.settled_unowned.len() >= MAX_UNOWNED_SETTLED_OPS {
            let Some(&(_, _, oldest)) = self.settled_unowned.front() else { break };
            if now.saturating_duration_since(oldest) < UNOWNED_KEEP {
                break;
            }
            self.settled_unowned.pop_front();
        }
        self.settled_unowned.push_back((op_n, state, now));
    }

    pub(crate) fn mint_op(&mut self, install: InstallToken, generation: u64, slot: usize) -> Op {
        let n = self.next_op;
        self.next_op += 1;
        Op::new(install, n, generation, slot as u8)
    }

    pub(crate) fn push_pending(&mut self, slot: usize, pending: PendingOp) {
        self.slots[slot].pending.push_back(pending);
    }

    /// [`Self::push_pending`] for an install whose unit reports `latency` (`UnitInfo::latency`, never
    /// under 0): the projection sums it for its seat until its op settles.
    pub(crate) fn push_install(&mut self, slot: usize, pending: PendingOp, latency: Frame) {
        self.slots[slot].latencies.insert(pending.op.n(), latency.max(0));
        self.push_pending(slot, pending);
    }

    pub(crate) fn slot_held(&self, slot: usize) -> bool {
        self.slots.get(slot).is_some_and(SlotModel::held)
    }

    pub(crate) fn poll(&self, table: &Table, op: Op) -> OpState {
        if let Some(state) = table.settled(op) {
            return state;
        }
        if let Some(&(_, state, _)) = self.settled_unowned.iter().rev().find(|&&(n, _, _)| n == op.n()) {
            return state;
        }
        let slot = usize::from(op.slot());
        if let Some(pending) = self.slots.get(slot).and_then(|s| s.pending.iter().find(|p| p.op == op)) {
            return pending.state;
        }
        if op.generation() < self.generation {
            OpState::Rebuilt
        } else {
            OpState::Pending
        }
    }

    pub(crate) fn snapshot(&mut self) -> ChainRev {
        if self.cached_rev != self.rev {
            let chains: [ChainState; SLOT_COUNT] = std::array::from_fn(|s| {
                let slot = &self.slots[s];
                let mut units = Vec::new();
                let mut latency: Frame = 0;
                for plate in &slot.plates {
                    if plate.legacy {
                        continue;
                    }
                    if plate.seated_in_engine {
                        latency += plate.latency;
                    }
                    units.push(plate.to_unit_state());
                }
                ChainState { units, latency, held: slot.chain_held() }
            });
            self.cached_chains = Arc::new(chains);
            self.cached_rev = self.rev;
        }
        ChainRev { generation: self.generation, rev: self.rev, chains: self.cached_chains.clone() }
    }

    /// The snapshot for a drain that read engine generation `gen`: between the model's advance and the
    /// swap's publish of `gen + 1` (under `settings` + `ends`), the old generation's last snapshot, so
    /// a drain never pairs the new chains with the old engine's generation and overview.
    pub(crate) fn snapshot_for(&mut self, gen: u64) -> ChainRev {
        if gen != self.generation && gen == self.outgoing.generation {
            return self.outgoing.clone();
        }
        self.snapshot()
    }

    /// Move to generation `next` (from then on the old generation's events are ignored), freezing the
    /// old generation's last snapshot for the feed until the swap publishes `next`.
    pub(crate) fn advance(&mut self, next: u64) {
        self.outgoing = self.snapshot();
        self.generation = next;
    }

    pub(crate) fn chain_told(&mut self, rev: u64, seq: u64) {
        for slot in &mut self.slots {
            for plate in &mut slot.plates {
                if !plate.legacy && plate.added_rev <= rev && plate.told_seq.is_none() {
                    plate.told_seq = Some(seq);
                }
            }
        }
    }

    /// The seq of the first feed frame that told `id`'s plate (`EngineHost::told`).
    pub(crate) fn told(&self, id: UnitId) -> Option<u64> {
        self.find_plate(id).and_then(|(_, p)| p.told_seq)
    }

    pub(crate) fn find_plate(&self, id: UnitId) -> Option<(usize, &Plate)> {
        for (s, slot) in self.slots.iter().enumerate() {
            if let Some(p) = slot.plates.iter().find(|p| p.id == id) {
                return Some((s, p));
            }
        }
        None
    }

    pub(crate) fn find_plate_mut(&mut self, id: UnitId) -> Option<(usize, &mut Plate)> {
        for (s, slot) in self.slots.iter_mut().enumerate() {
            if let Some(p) = slot.plates.iter_mut().find(|p| p.id == id) {
                return Some((s, p));
            }
        }
        None
    }

    pub(crate) fn has_live_plate(&self, id: UnitId) -> bool {
        self.find_plate(id).is_some_and(|(_, p)| !p.is_failed_add())
    }

    pub(crate) fn has_non_legacy_plate(&self) -> bool {
        self.slots.iter().any(|s| s.plates.iter().any(|p| !p.legacy))
    }

    pub(crate) fn has_legacy_plate(&self) -> bool {
        self.slots.iter().any(|s| s.plates.iter().any(|p| p.legacy))
    }

    /// Number of occupied seats/reservations in `slot` (excluding unseated failed-add plates).
    pub(crate) fn active_seat_count(&self, slot: usize) -> usize {
        self.slots[slot].plates.iter().filter(|p| !p.is_failed_add()).count()
    }

    /// `slot`'s plates, in order.
    pub(crate) fn plate_ids(&self, slot: usize) -> Vec<UnitId> {
        self.slots[slot].plates.iter().map(|p| p.id).collect()
    }

    /// Whether an exchange the engine has not answered yet takes `id` out of `slot`.
    pub(crate) fn leaves_by_queued_exchange(&self, slot: usize, id: UnitId) -> bool {
        self.slots[slot].pending.iter().any(|p| matches!(&p.kind, PendingKind::Exchange { out, .. } if out.contains(&id)))
    }

    /// The slot gains the exchanges applied since the last call set, as the commands that keep them: for the
    /// settings to take under their lock ([`super::unit_host::drain`], and a rebuild for its new engine), so
    /// what is saved and replayed is the level heard.
    pub(crate) fn take_levels(&mut self) -> impl Iterator<Item = Command> {
        std::mem::take(&mut self.levels).into_iter().enumerate().filter_map(|(s, gain)| gain.map(|g| Command::SetSlotGain(s as u8, g)))
    }

    /// An exchange applied in `slot`: the plates `out` go, those of `into` come, seated, and the gain is the
    /// settings' to take. The rows of `out` are the caller's to end ([`Table::finish_replaced`]).
    fn land_exchange(&mut self, slot: usize, into: &[Arrival], out: &[UnitId], gain: f32, table: &mut Table) {
        self.slots[slot].plates.retain(|p| !out.contains(&p.id));
        for unit in into {
            let token = unit.op.install();
            table.mark_seated(token, self.generation);
            // One the shutdown let go meanwhile shows no plate: its box is its owner's, whenever it comes.
            let Some((spec, staged)) = table.take_staged(token) else { continue };
            self.add_plate(slot, unit.id, &spec, usize::MAX, staged.bypassed, token);
            if let Some(a) = staged.activated {
                self.set_activated(slot, unit.id, false, a);
            }
            if let Some(params) = staged.params {
                self.set_committed(slot, unit.id, params);
            }
            if let Some((_, plate)) = self.find_plate_mut(unit.id) {
                plate.state = PlateState::Seated;
                plate.seat(plate.latency.max(0));
            }
        }
        self.levels[slot] = Some(gain);
        self.bump_rev();
    }

    /// Whether `slot` currently has a head source (seated or pending install, not pending remove).
    pub(crate) fn head_source_id(&self, slot: usize, exclude: Option<UnitId>) -> Option<UnitId> {
        let projected = self.slots[slot].projected();
        projected
            .seats
            .first()
            .copied()
            .filter(|&(id, source)| source && exclude != Some(id))
            .map(|(id, _)| id)
    }

    /// A source of `slot` newer than `id` (by its plate's `added_rev`): `Some(true)` when one is seated
    /// in this engine (its install applied as a source), `Some(false)` when one's install is still in
    /// the queue, unanswered or held, whatever is queued behind it. `None`: `id` may go to the head.
    pub(crate) fn newer_source(&self, slot: usize, id: UnitId) -> Option<bool> {
        let sm = &self.slots[slot];
        let rev = sm.plates[sm.find(id)?].added_rev;
        let newer = |other: UnitId| other != id && sm.find(other).is_some_and(|i| sm.plates[i].added_rev > rev);
        if sm.plates.iter().any(|p| p.seated_in_engine && p.seated_source == Some(true) && !p.legacy && newer(p.id)) {
            return Some(true);
        }
        sm.pending
            .iter()
            .any(|p| matches!(p.kind, PendingKind::Install { source: true, is_reload: false, .. }) && newer(p.unit))
            .then_some(false)
    }

    /// Whether a plate that holds or awaits a seat stands ahead of `id` in `slot`'s plate order: one
    /// seated in this engine, or one whose owner still holds its unit (out after a rebuild, parked or
    /// reseating, which a rebuild leaves `failed` with no seat). A failed add (its id freed) holds none,
    /// nor does one whose removal is queued: it is gone before an install pushed now is judged.
    pub(crate) fn live_plate_ahead(&self, slot: usize, id: UnitId, table: &Table) -> bool {
        let sm = &self.slots[slot];
        let leaving = |p: &Plate| {
            sm.pending.iter().any(|q| q.unit == p.id && matches!(q.kind, PendingKind::Remove { .. }))
        };
        sm.find(id).is_some_and(|pos| {
            sm.plates[..pos]
                .iter()
                .any(|p| (p.seated_in_engine || table.has_active_row(p.id)) && !leaving(p))
        })
    }

    /// Whether an install queued in `slot` takes `id`'s seat (`replaces: Some(id)`, another id's: a
    /// newer source taking the head) and the engine has not answered it yet.
    pub(crate) fn seat_taken_by_queued_install(&self, slot: usize, id: UnitId) -> bool {
        self.slots[slot].pending.iter().any(|p| {
            p.unit != id && matches!(p.kind, PendingKind::Install { replaces: Some(r), is_reload: false, .. } if r == id)
        })
    }

    /// The messages pushed on `slot`'s port whose answer the model has not taken yet: never fewer than
    /// the port holds ([`super::unit_host::Table::port_claimed_ahead`]).
    pub(crate) fn queued(&self, slot: usize) -> usize {
        self.slots[slot].pending.len()
    }

    /// Whether `slot` has any head source plate (even loading/reseating) for capacity check.
    pub(crate) fn has_head_source_plate(&self, slot: usize) -> bool {
        self.slots[slot]
            .plates
            .iter()
            .find(|p| !p.is_failed_add())
            .is_some_and(|p| p.source)
    }

    /// A host add's match (D9), under `state` before its mint: `Some(Ok(token))` when a live plate of
    /// `slot` already is the unit (id `id`, the kind and plugin identity `spec` names, applied, neither a
    /// failed add nor `Leaving`), with that plate's `added_by`; `Some(Err(why))` when another plate holds
    /// the id (the other slot, another kind or plugin, a `Leaving` one, or this unit's that has not
    /// applied yet: its own add may still fail, and adding beside it would double it); `None` when no
    /// plate holds it (a failed add's does not: the add replaces it).
    pub(crate) fn host_match(&self, slot: usize, id: UnitId, spec: &Spec) -> Option<Result<InstallToken, String>> {
        let (s, plate) = self.find_plate(id).filter(|(_, p)| !p.is_failed_add())?;
        let same = match spec {
            Spec::Plugin(plugin) => plate.kind == UnitKind::Plugin && plate.plugin.as_ref() == Some(plugin),
            Spec::Builtin { kind, .. } => plate.kind == *kind && plate.plugin.is_none(),
            Spec::Legacy => false,
        };
        if s == slot && !plate.legacy && same && plate.applied && plate.state != PlateState::Leaving {
            return Some(Ok(plate.added_by));
        }
        Some(Err(format!("unit id {id} is held by another unit, or by this one still loading or leaving")))
    }

    /// A host add's plate index (D9), under `state`: right after the nearest of `place`'s record units
    /// (nearest last) that is a plate of `slot` now, else at the head: after the slot's source, when its
    /// first plate is one (an effect never goes ahead of it). `End` is the slot's end. Counted as the
    /// plates will stand once `add_plate` has dropped a failed add's plate under `id`.
    pub(crate) fn host_place(&self, slot: usize, id: UnitId, place: &lf_rig::Place) -> usize {
        let plates: Vec<&Plate> = self.slots[slot].plates.iter().filter(|p| !(p.id == id && p.is_failed_add())).collect();
        let live = |p: &&Plate| !p.is_failed_add();
        match place {
            lf_rig::Place::End => plates.len(),
            lf_rig::Place::After(before) => before
                .iter()
                .rev()
                .find_map(|anchor| plates.iter().position(|p| p.id == *anchor && live(p)))
                .map(|i| i + 1)
                .unwrap_or_else(|| match plates.iter().position(live) {
                    Some(first) if plates[first].source => first + 1,
                    _ => 0,
                }),
        }
    }

    /// Add a new plate at plate index `at`, made by the add whose row `token` names. If an un-removed
    /// failed-add plate already carries `id`, it is cleared first (its id was freed by `failed()`).
    pub(crate) fn add_plate(&mut self, slot: usize, id: UnitId, spec: &Spec, at: usize, bypassed: bool, token: InstallToken) {
        // Clear any leftover failed-add plate with the same freed id.
        for s in &mut self.slots {
            s.plates.retain(|p| !(p.id == id && p.is_failed_add()));
        }
        let legacy = matches!(spec, Spec::Legacy);
        let (kind, plugin, params, source) = match spec {
            Spec::Plugin(p) => (UnitKind::Plugin, Some(p.clone()), None, false),
            Spec::Builtin { kind, params } => (*kind, None, Some(params.clone()), *kind == UnitKind::Synth),
            Spec::Legacy => (UnitKind::Plugin, None, None, false),
        };
        if !legacy {
            self.bump_rev();
        }
        let added_rev = self.rev;
        let idx = at.min(self.slots[slot].plates.len());
        self.slots[slot].plates.insert(
            idx,
            Plate {
                id,
                legacy,
                kind,
                plugin,
                params,
                bypass: bypassed,
                source,
                name: String::new(),
                latency: 0,
                state: PlateState::Loading,
                error: None,
                parked: false,
                held: false,
                reloading: false,
                seated_in_engine: false,
                withdrawn: false,
                reseating_since: None,
                added_rev,
                told_seq: None,
                seated_source: None,
                reload_plugin: None,
                reload_activated: None,
                added_by: token,
                applied: false,
                engine_latency: 0,
            },
        );
    }

    /// The chains as the rig record reads them (`lf_rig::RigView`, D3): both slots' plates in chain
    /// order, legacy rows left out, copied with the revision the feed's `chains` carry. The caller takes
    /// it under `state` and releases the lock before it projects anything (`engine_io/rig`).
    pub(crate) fn rig_view(&self) -> lf_rig::RigView {
        let plate = |p: &Plate| lf_rig::PlateView {
            id: p.id,
            added_by: p.added_by,
            kind: p.kind,
            plugin: p.plugin.as_ref().map(|r| lf_rig::PluginRefView { format: r.format.clone(), path: r.path.clone(), id: r.id.clone() }),
            name: p.name.clone(),
            params: if p.kind == UnitKind::Plugin { None } else { p.params.clone() },
            bypass: p.bypass,
            source: p.source,
            state: match p.state {
                PlateState::Loading => lf_rig::PlateState::Loading,
                PlateState::Waiting => lf_rig::PlateState::Waiting,
                PlateState::Seated => lf_rig::PlateState::Seated,
                PlateState::Leaving => lf_rig::PlateState::Leaving,
                PlateState::Failed => lf_rig::PlateState::Failed,
            },
            applied: p.applied,
            failed_add: p.is_failed_add(),
        };
        let slot = |s: usize| self.slots.get(s).map(|m| m.plates.iter().filter(|p| !p.legacy).map(plate).collect()).unwrap_or_default();
        lf_rig::RigView { rev: self.rev, slots: [slot(0), slot(1)] }
    }

    pub(crate) fn remove_plate(&mut self, slot: usize, id: UnitId) -> bool {
        let Some(pos) = self.slots[slot].find(id) else { return false };
        let legacy = self.slots[slot].plates[pos].legacy;
        self.slots[slot].plates.remove(pos);
        if !legacy {
            self.bump_rev();
        }
        true
    }

    pub(crate) fn set_activated(&mut self, slot: usize, id: UnitId, is_reload: bool, a: Activated) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        let legacy = plate.legacy;
        if is_reload {
            plate.reload_activated = Some(a);
        } else {
            plate.name = a.name;
            plate.source = a.source;
            plate.latency = a.latency;
            if !legacy {
                self.bump_rev();
            }
        }
    }

    pub(crate) fn set_committed(&mut self, slot: usize, id: UnitId, params: Params) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        let legacy = plate.legacy;
        plate.params = Some(params);
        if !legacy {
            self.bump_rev();
        }
    }

    pub(crate) fn mark_reloading(&mut self, slot: usize, id: UnitId, plugin: PluginRef) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        plate.reloading = true;
        plate.state = PlateState::Loading;
        plate.reload_plugin = Some(plugin);
        plate.reload_activated = None;
        if !plate.legacy {
            self.bump_rev();
        }
    }

    pub(crate) fn cancel_reloading(&mut self, slot: usize, id: UnitId) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        if plate.reloading {
            plate.reloading = false;
            plate.held = false;
            plate.reload_plugin = None;
            plate.reload_activated = None;
            if plate.seated_in_engine && plate.state != PlateState::Leaving {
                plate.state = if plate.parked { PlateState::Failed } else { PlateState::Seated };
            }
            if !plate.legacy {
                self.bump_rev();
            }
        }
    }

    pub(crate) fn mark_parked(&mut self, slot: usize, id: UnitId, why: String) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        plate.state = PlateState::Failed;
        plate.parked = true;
        plate.error = Some(why);
        plate.held = false;
        plate.reseating_since = None;
        if !plate.legacy {
            self.bump_rev();
        }
    }

    pub(crate) fn mark_failed(&mut self, slot: usize, id: UnitId, why: String) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        plate.state = PlateState::Failed;
        plate.parked = false;
        plate.seated_in_engine = false;
        plate.withdrawn = false;
        plate.held = false;
        plate.reloading = false;
        plate.reseating_since = None;
        plate.error = Some(why);
        if !plate.legacy {
            self.bump_rev();
        }
    }

    pub(crate) fn mark_leaving(&mut self, slot: usize, id: UnitId) {
        let Some(pos) = self.slots[slot].find(id) else { return };
        let plate = &mut self.slots[slot].plates[pos];
        plate.state = PlateState::Leaving;
        if !plate.legacy {
            self.bump_rev();
        }
    }

    /// The engine index at which `id` is inserted in `slot`: the plates ahead of its own that hold a
    /// seat once every queued op has applied ([`SlotModel::projected`]; this install runs after them).
    /// So a unit that resubmits while a move past it is queued lands where that move put the plates,
    /// and one behind a source whose install is queued counts that source at the head.
    pub(crate) fn engine_index_for_insert(&self, slot: usize, id: UnitId) -> usize {
        let order = self.slots[slot].projected();
        let ahead = order.plates.iter().position(|&x| x == id).unwrap_or(order.plates.len());
        order.seats_among(&order.plates[..ahead])
    }

    /// Whether an install of `id` that takes no seat it holds or replaces finds `slot` full once every
    /// queued op has applied ([`SlotModel::projected`], the projection its index is counted on): the
    /// engine refuses it `Full` (`Rack::judge`: a new seat with `MAX_UNITS` seats). A seat whose
    /// removal is queued ahead counts as gone, as in the engine: a full chain's leaving seat holds the
    /// slot's messages until it has gone (`Slot::busy`), and under the bound a new seat fits beside it.
    /// An install queued ahead that the engine then refuses for another reason is counted: the
    /// refusal here is then one the engine would not have made (the class no index rule closes).
    pub(crate) fn full_for_new_seat(&self, slot: usize, id: UnitId) -> bool {
        let order = self.slots[slot].projected();
        !order.has_seat(id) && order.seats.len() >= lf_engine::MAX_UNITS
    }

    /// Whether an install of `id` sent at `at` (an effect's index; a source's is the head) whose unit
    /// reports `info` (as the engine reads it: `UnitInfo::latency` never under 0), in the seat
    /// `replaces` names or the one `id` holds or else a new one, takes `slot`'s chain past `max` (the
    /// engine's `max_chain_latency` at its rate) once every queued op has applied ([`SlotModel::
    /// projected`], the projection its index is counted on): the engine refuses it `Latency`, by the
    /// same comparison (`Rack::judge`: `latency > max - (sum - before)`, the seat it takes subtracting
    /// its unit's). Each seat sums its engine's latency, never its plate's activation (a reseat queued
    /// or not sent yet: [`Plate::engine_latency`]), and each queued install its unit's. Where the
    /// engine refuses for a reason it judges first, it is left to the engine, so the host never
    /// answers `Latency` for an install the engine answers otherwise: `Unknown` and `Id` (a seat
    /// `replaces` names that the projection does not hold, or one beside `id`'s own) and `Placement`
    /// (a replacement in another role than its seat's, a source behind the head or beside a source
    /// head it does not replace, an effect ahead of a source), judged by `Rack::judge`'s rules on each
    /// seat's role in the engine (its last applied install's, [`Plate::seated_source`], never its
    /// plate's activation; a queued install's its own). An install queued ahead that the engine then
    /// refuses is counted, as for `Full`. `None`: the engine judges a reason first; `Some(over)`: the
    /// budget is the engine's first question for it.
    pub(crate) fn latency_over_budget(
        &self,
        slot: usize,
        id: UnitId,
        at: usize,
        replaces: Option<UnitId>,
        info: UnitInfo,
        max: Frame,
    ) -> Option<bool> {
        let sm = &self.slots[slot];
        let order = sm.projected();
        let into = match replaces {
            Some(r) if !order.has_seat(r) || (r != id && order.has_seat(id)) => return None,
            Some(r) => Some(r),
            None => order.has_seat(id).then_some(id),
        };
        let role_of = |k: usize| {
            let (x, projected) = order.seats[k];
            let queued = sm.pending.iter().any(|p| p.unit == x && matches!(p.kind, PendingKind::Install { .. }));
            if queued {
                projected
            } else {
                sm.find(x).and_then(|i| sm.plates[i].seated_source).unwrap_or(projected)
            }
        };
        let k = into.and_then(|x| order.seat(x));
        let role = !order.seats.is_empty() && role_of(0);
        let t = match k {
            Some(k) => k,
            None if info.source => 0,
            None => at.min(order.seats.len()),
        };
        if replaces.is_some() && k.is_some_and(|k| role_of(k) != info.source) {
            return None;
        }
        let head_source = role && k != Some(0);
        if (info.source && t > 0) || (info.source && k.is_none() && role) || (!info.source && t == 0 && head_source) {
            return None;
        }
        let sum: Frame = order.seats.iter().map(|&(x, _)| order.seat_latency(x)).sum();
        let before = into.map_or(0, |k| order.seat_latency(k));
        Some(info.latency.max(0) > max - (sum - before))
    }

    /// Whether `id` currently has a pending install in `slot`'s queue.
    pub(crate) fn has_pending_install(&self, slot: usize, id: UnitId) -> bool {
        self.slots[slot]
            .pending
            .iter()
            .any(|p| p.unit == id && matches!(p.kind, PendingKind::Install { .. }))
    }

    /// The first non-refused pending `Install` in `slot`'s engine order whose `replaces == Some(id)`:
    /// returns `(install_token, is_reload)`. Used when `Left::Replaced` is reaped before `Event::Seat`
    /// drains to tell whether a same-id reload candidate or a different-id install replaced `id`.
    pub(crate) fn first_pending_replacer(
        &self,
        slot: usize,
        id: UnitId,
        table: &Table,
    ) -> Option<(InstallToken, bool)> {
        self.slots[slot].pending.iter().find_map(|p| match p.kind {
            PendingKind::Install { token, is_reload, replaces: Some(old_id), .. }
                if old_id == id && !table.is_install_refused(p.op.n()) =>
            {
                Some((token, is_reload))
            }
            _ => None,
        })
    }

    /// Whether `id` currently has a pending remove in `slot`'s queue; returns its op.
    pub(crate) fn pending_remove_op(&self, slot: usize, id: UnitId) -> Option<Op> {
        self.slots[slot]
            .pending
            .iter()
            .find(|p| p.unit == id && matches!(p.kind, PendingKind::Remove { .. }))
            .map(|p| p.op)
    }

    /// Whether `id` currently has a pending remove in any slot's queue.
    pub(crate) fn has_pending_remove(&self, id: UnitId) -> bool {
        self.slots
            .iter()
            .any(|s| s.pending.iter().any(|p| p.unit == id && matches!(p.kind, PendingKind::Remove { .. })))
    }

    /// Whether `id` currently has a pending withdraw in `slot`'s queue.
    pub(crate) fn has_pending_withdraw(&self, slot: usize, id: UnitId) -> bool {
        self.slots[slot]
            .pending
            .iter()
            .any(|p| p.unit == id && matches!(p.kind, PendingKind::Withdraw))
    }

    /// Translate plate index `to` for moving `id` within `slot` into the plates it goes behind and the
    /// engine index when the pushed `Move` executes. `to` indexes the chain as it stands (as the UI
    /// draws it: a plate whose removal is queued still on it, a queued move not yet shown), while the
    /// move applies after every op queued ahead of it: the plates the player put ahead of `id` are found
    /// in the order those ops leave, and `id` goes right behind the last of them there. Its engine index
    /// counts the plates ahead of it there that will hold a seat when the move runs (a failed or
    /// reseating plate holds none). A source whose install is queued and whose plate is not at the head
    /// yet is drawn where its add put it (the row's end), so no index says anything about it: `id` goes
    /// behind it, as an effect always is. A source drawn at the head is the player's to name: an effect
    /// put ahead of it is sent as asked, and the engine refuses it (`Placement`).
    pub(crate) fn translate_move(&self, slot: usize, id: UnitId, to: usize) -> Result<(PlateTarget, usize), String> {
        let s = &self.slots[slot];
        let projected = s.projected();
        if !projected.has_seat(id) {
            return Err(format!("unit {id} is not seated in slot {slot}"));
        }
        let shown: Vec<UnitId> = s.plates.iter().map(|p| p.id).filter(|&x| x != id).collect();
        let put_ahead: BTreeSet<UnitId> = shown[..to.min(shown.len())].iter().copied().collect();
        let order = projected.rest(id);
        let unplaced = s.order().unplaced;
        let behind_source = order.iter().take_while(|x| projected.placed.contains(x) && unplaced.contains(x)).count();
        let at = order.iter().rposition(|x| put_ahead.contains(x)).map_or(0, |i| i + 1).max(behind_source);
        Ok((PlateTarget { ahead: order[..at].to_vec() }, projected.seats_among(&order[..at])))
    }

    /// Project an `Event::Seat` into the model and table.
    pub(crate) fn on_seat(
        &mut self,
        gen: u64,
        slot: u8,
        unit: UnitId,
        op: SeatOp,
        outcome: SeatOutcome,
        table: &mut Table,
        protocol_errors: &AtomicU64,
    ) {
        if gen != self.generation {
            return;
        }
        let s = usize::from(slot);
        if s >= SLOT_COUNT {
            protocol_errors.fetch_add(1, Relaxed);
            log::error!("[engine_io] Event::Seat for out-of-range slot {slot}");
            return;
        }
        let matches_head = self.slots[s]
            .pending
            .front()
            .is_some_and(|head| head.unit == unit && head.seat_op == op);
        if !matches_head {
            protocol_errors.fetch_add(1, Relaxed);
            log::error!(
                "[engine_io] slot {s}: protocol error: Event::Seat ({op:?} unit {unit} {outcome:?}) does not match head {:?}",
                self.slots[s].pending.front().map(|h| (h.seat_op, h.unit))
            );
            return;
        }
        match outcome {
            SeatOutcome::Waiting => {
                let mut rev_bump = false;
                if let Some(head) = self.slots[s].pending.front_mut() {
                    head.state = OpState::Held;
                    rev_bump = matches!(head.kind, PendingKind::Exchange { .. });
                    let is_install = matches!(head.kind, PendingKind::Install { .. });
                    if let Some(pos) = self.slots[s].find(unit) {
                        let plate = &mut self.slots[s].plates[pos];
                        plate.held = true;
                        if is_install {
                            plate.state = PlateState::Waiting;
                        }
                        rev_bump = !plate.legacy;
                    }
                }
                if rev_bump {
                    self.bump_rev();
                }
            }
            SeatOutcome::Applied => {
                let head = self.slots[s].pending.pop_front().expect("checked head");
                let latency = self.slots[s].latencies.remove(&head.op.n());
                self.record_settled(table, head.op, OpState::Applied);
                let mut rev_bump = false;
                // Its place, from the order as it stood: the seats as the engine applied it, the
                // plates by the rule ([`Order`]). The `Chain` behind this answer only confirms it, and a
                // move that changed no seat sends none.
                let mut order = self.slots[s].order();
                order.apply(unit, &head.kind, Replay::Engine);
                match head.kind {
                    PendingKind::Install { token, is_reload, replaces, source, .. } => {
                        table.mark_seated(token, gen);
                        if is_reload {
                            table.promote_reload(token);
                            if self.slots[s].retarget_pending_remove(unit, token) {
                                table.transfer_remove_to_promoted(token, gen);
                            }
                        }
                        table.clear_install_receipt(token, head.op.n());
                        if let Some(old_id) = replaces {
                            if old_id != unit {
                                if let Some(old_pos) = self.slots[s].find(old_id) {
                                    rev_bump |= !self.slots[s].plates[old_pos].legacy;
                                    self.slots[s].plates.remove(old_pos);
                                }
                                table.finish_replaced(old_id, false);
                            }
                        }
                        if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            if is_reload {
                                if let Some(p) = plate.reload_plugin.take() {
                                    plate.plugin = Some(p);
                                }
                                if let Some(a) = plate.reload_activated.take() {
                                    plate.name = a.name;
                                    plate.source = a.source;
                                    plate.latency = a.latency;
                                }
                                plate.reloading = false;
                            }
                            if plate.state != PlateState::Leaving {
                                plate.state = PlateState::Seated;
                            }
                            plate.seat(latency.unwrap_or(0));
                            rev_bump |= !plate.legacy;
                        }
                        if source && !is_reload {
                            for old_id in self.take_older_sources_out_of_engine(s, unit, table) {
                                table.finish_replaced(old_id, false);
                                order.drop_plate(old_id);
                                rev_bump = true;
                            }
                        }
                    }
                    PendingKind::Remove { owner_token } => {
                        if let Some(pos) = self.slots[s].find(unit) {
                            rev_bump |= !self.slots[s].plates[pos].legacy;
                            self.slots[s].plates.remove(pos);
                        }
                        if head.op.install() != 0 {
                            table.note_remove_settled(head.op.install(), head.op.n(), OpState::Applied);
                        }
                        if let Some(tok) = owner_token {
                            table.finish_remove(tok);
                        }
                    }
                    PendingKind::Withdraw => {
                        let has_pending_install = self.has_pending_install(s, unit);
                        let now = self.now(Instant::now());
                        if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.withdrawn = true;
                            plate.held = false;
                            // Arm the withdrawal deadline only while this withdrawal still awaits a
                            // resubmit (not if a timely resubmit is already pending/held, or parked/leaving).
                            if !has_pending_install && !plate.parked && plate.state != PlateState::Leaving {
                                plate.reseating_since = Some(now);
                            }
                            rev_bump |= !plate.legacy;
                        }
                    }
                    PendingKind::Move { .. } => {
                        if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.held = false;
                            rev_bump |= !plate.legacy;
                        }
                    }
                    PendingKind::Exchange { into, out, gain } => {
                        self.settle_arrivals(&into, OpState::Applied, table);
                        self.land_exchange(s, &into, &out, gain, table);
                        out.iter().for_each(|&id| table.finish_replaced(id, true));
                    }
                }
                rev_bump |= self.slots[s].arrange(&order.plates);
                if rev_bump {
                    self.bump_rev();
                }
            }
            SeatOutcome::Refused(why) => {
                let head = self.slots[s].pending.pop_front().expect("checked head");
                self.slots[s].latencies.remove(&head.op.n());
                let mut rev_bump = false;
                match head.kind {
                    PendingKind::Install { token, is_reload, .. } => {
                        self.record_settled(table, head.op, OpState::Refused(why));
                        table.clear_install_receipt(token, head.op.n());
                        if is_reload {
                            if table.fail_reload(token) {
                                if let Some(pos) = self.slots[s].find(unit) {
                                    let plate = &mut self.slots[s].plates[pos];
                                    plate.reloading = false;
                                    plate.held = false;
                                    plate.reload_plugin = None;
                                    plate.reload_activated = None;
                                    if plate.seated_in_engine && plate.state != PlateState::Leaving {
                                        plate.state = if plate.parked { PlateState::Failed } else { PlateState::Seated };
                                    }
                                    rev_bump |= !plate.legacy;
                                }
                            }
                        } else if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.held = false;
                            rev_bump |= !plate.legacy;
                        }
                    }
                    PendingKind::Remove { owner_token } if why == lf_engine::SeatRefusal::Unknown => {
                        // No seat with this id exists in the engine: nothing left to remove. Settle
                        // as done (`Applied`) so the plate goes and the owner gets its terminal.
                        self.record_settled(table, head.op, OpState::Applied);
                        if let Some(pos) = self.slots[s].find(unit) {
                            rev_bump |= !self.slots[s].plates[pos].legacy;
                            self.slots[s].plates.remove(pos);
                        }
                        if head.op.install() != 0 {
                            table.note_remove_settled(head.op.install(), head.op.n(), OpState::Applied);
                        }
                        if let Some(tok) = owner_token {
                            table.finish_remove(tok);
                        }
                    }
                    PendingKind::Remove { owner_token } => {
                        self.record_settled(table, head.op, OpState::Refused(why));
                        if head.op.install() != 0 {
                            table.note_remove_settled(head.op.install(), head.op.n(), OpState::Refused(why));
                        }
                        if let Some(tok) = owner_token {
                            table.cancel_remove(tok);
                        }
                        if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.held = false;
                            if plate.state == PlateState::Leaving {
                                plate.state = if plate.parked {
                                    PlateState::Failed
                                } else if plate.seated_in_engine {
                                    PlateState::Seated
                                } else {
                                    PlateState::Failed
                                };
                            }
                            rev_bump |= !plate.legacy;
                        }
                    }
                    PendingKind::Exchange { into, out, .. } => {
                        // The old chain plays on, untouched; each new unit's owner ends on its box.
                        self.record_settled(table, head.op, OpState::Refused(why));
                        self.settle_arrivals(&into, OpState::Refused(why), table);
                        table.keep_tones(&out, false);
                        rev_bump = true;
                    }
                    PendingKind::Withdraw | PendingKind::Move { .. } => {
                        self.record_settled(table, head.op, OpState::Refused(why));
                        if let Some(pos) = self.slots[s].find(unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.held = false;
                            rev_bump |= !plate.legacy;
                        }
                    }
                }
                if rev_bump {
                    self.bump_rev();
                }
            }
        }
    }

    /// An exchange was answered: so was each unit's own op, which its owner polls.
    fn settle_arrivals(&mut self, into: &[Arrival], state: OpState, table: &mut Table) {
        for unit in into {
            self.record_settled(table, unit.op, state);
            table.clear_install_receipt(unit.op.install(), unit.op.n());
        }
    }

    /// Source `unit`'s install applied at the head of `slot` (answered by its `Seat`, or found applied
    /// by a rebuild's handoff): take the plates of every older source of that slot whose seat is out of
    /// this engine (evicted and not back yet, or parked after a failed re-activation) and return their
    /// ids for the caller to end as a replacement would (`Table::finish_replaced`: `Back::Dismissed`,
    /// the tone retires). The engine holds no seat of theirs for the install to name in `replaces`, so
    /// without this each kept its owner and tone until its retry found the newer head. Nothing ends one
    /// earlier: a newer source the engine refuses costs the older one nothing (its retry meanwhile
    /// answers `Behind`, `UnitHost::submit`, so it never has an install queued behind the newer one's).
    /// One with an op still queued is leaving or seated and is left to that op; a failed add (its id
    /// freed) is the player's to remove. Each is judged by the role it last seated in (its reported one
    /// if it never seated): an effect parked for coming back a source was never the slot's source, and
    /// a source parked for coming back an effect (refused, say, for its latency) still was.
    fn take_older_sources_out_of_engine(&mut self, slot: usize, unit: UnitId, table: &Table) -> Vec<UnitId> {
        let older = self.older_sources_out_of_engine(slot, unit, table);
        self.slots[slot].plates.retain(|p| !older.contains(&p.id));
        older
    }

    /// The older sources of `slot` that source `unit`'s install would take out when it applies at the
    /// head ([`Self::take_older_sources_out_of_engine`]): each one's row live, its seat out of this
    /// engine (a rebuild's eviction it has not reseated from, or parked) and no op of its queued.
    fn older_sources_out_of_engine(&self, slot: usize, unit: UnitId, table: &Table) -> Vec<UnitId> {
        let sm = &self.slots[slot];
        let Some(rev) = sm.find(unit).map(|i| sm.plates[i].added_rev) else { return Vec::new() };
        sm.plates
            .iter()
            .filter(|p| {
                p.seated_source.unwrap_or(p.source)
                    && p.id != unit
                    && !p.legacy
                    && !p.seated_in_engine
                    && p.state != PlateState::Leaving
                    && p.added_rev < rev
                    && table.has_active_row(p.id)
                    && !sm.pending.iter().any(|q| q.unit == p.id)
            })
            .map(|p| p.id)
            .collect()
    }

    /// Whether a plate of `slot` other than `unit` still holds the slot's source role, as a host add's
    /// first install must leave it (D9, `UnitHost::submit`): its row live, not leaving, and a source by
    /// the role its last applied install seated it in (`seated_source`; its reported role if it never
    /// applied). It keeps that role until an install in another role applies or it leaves, whatever is
    /// queued for it meanwhile and wherever its seat is: a reseat as an effect the engine may still
    /// refuse (for its latency, say), a rebuild's eviction it has not reseated from, a park. No
    /// projected seat need show it (`head_source_id` projects the reported role), and a source install
    /// applying while it stands takes it out ([`Self::take_older_sources_out_of_engine`]).
    pub(crate) fn source_role_held(&self, slot: usize, unit: UnitId, table: &Table) -> bool {
        self.slots[slot].plates.iter().any(|p| {
            p.id != unit
                && !p.legacy
                && p.state != PlateState::Leaving
                && p.seated_source.unwrap_or(p.source)
                && table.has_active_row(p.id)
        })
    }

    /// Project an `Event::Chain` (or a snapshot read off `Engine::chain`) into the model.
    pub(crate) fn on_chain(&mut self, gen: u64, slot: u8, seats: &[ChainSeat]) {
        if gen != self.generation {
            return;
        }
        let s = usize::from(slot);
        if s >= SLOT_COUNT {
            return;
        }
        self.apply_chain_seats(s, seats);
    }

    fn apply_chain_seats(&mut self, s: usize, seats: &[ChainSeat]) {
        let mut changed = false;
        // Update attributes of each seated plate present in `seats`.
        for cs in seats {
            if let Some(pos) = self.slots[s].find(cs.unit) {
                let plate = &mut self.slots[s].plates[pos];
                let new_latency = Frame::from(cs.latency);
                plate.engine_latency = new_latency;
                if plate.bypass != cs.bypassed
                    || plate.latency != new_latency
                    || plate.kind != cs.kind
                    || !plate.seated_in_engine
                {
                    plate.bypass = cs.bypassed;
                    plate.latency = new_latency;
                    plate.kind = cs.kind;
                    plate.seated_in_engine = true;
                    if !plate.legacy {
                        changed = true;
                    }
                }
            }
        }
        // The plates that hold these seats take their order ([`Order::follow_seats`]). Each op's own
        // answer placed its plate already (`on_seat`), so this moves one only where the engine's order
        // is not the one the model replayed.
        let mut order = self.slots[s].order();
        order.seats = seats.iter().map(|cs| (cs.unit, false)).collect();
        order.follow_seats();
        if self.slots[s].arrange(&order.plates) {
            changed = true;
        }
        if changed {
            self.bump_rev();
        }
    }

    /// Project an `Event::UnitParam` (or an unsent param read off `Engine::unsent_unit_params`).
    pub(crate) fn on_unit_param(&mut self, gen: u64, unit: UnitId, param: UnitParam, value: f64) {
        if gen != self.generation {
            return;
        }
        self.apply_unit_param(unit, param, value);
    }

    fn apply_unit_param(&mut self, unit: UnitId, param: UnitParam, value: f64) {
        let Some((_, plate)) = self.find_plate_mut(unit) else { return };
        let legacy = plate.legacy;
        let params = plate.params.get_or_insert_with(Vec::new);
        let changed = if let Some((_, v)) = params.iter_mut().find(|(p, _)| *p == param) {
            let diff = *v != value;
            *v = value;
            diff
        } else {
            params.push((param, value));
            true
        };
        if changed && !legacy {
            self.bump_rev();
        }
    }

    /// Begin a rebuild into generation `next`: fold the old engine's chains and owed param answers
    /// into the model, then move `self.generation` to `next` so every later event from the old
    /// generation (eviction `Chain`s included) is ignored.
    pub(crate) fn begin_rebuild(
        &mut self,
        next: u64,
        old_chains: &[Vec<ChainSeat>; SLOT_COUNT],
        unsent_params: &[(UnitId, UnitParam, f64)],
    ) {
        for (s, seats) in old_chains.iter().enumerate() {
            self.apply_chain_seats(s, seats);
        }
        for &(unit, param, value) in unsent_params {
            self.apply_unit_param(unit, param, value);
        }
        self.advance(next);
    }

    /// Settle every pending op and plate after `old.evict_slots()` returned `returned`.
    pub(crate) fn settle_rebuild(
        &mut self,
        returned: Vec<(usize, Returned)>,
        table: &mut Table,
        now: Instant,
    ) {
        let now = self.now(now);
        // The ports are replaced with the engine: no install waits for room on one any more.
        table.clear_port_claims();
        // Index returned boxes by each row's latest install op for pending-op settling.
        let ret_info: BTreeMap<u64, (Left, bool)> = returned
            .iter()
            .filter_map(|(_, r)| table.install_op(r.token).map(|op_n| (op_n, (r.left, r.bypassed))))
            .collect();

        let mut rev_bump = false;
        let mut removed_owners: BTreeSet<InstallToken> = BTreeSet::new();
        let mut removed_finish: Vec<InstallToken> = Vec::new();
        let mut replaced_other_ids: Vec<UnitId> = Vec::new();
        let (mut exchanged, mut kept): (Vec<UnitId>, Vec<UnitId>) = Default::default();
        // 1. Settle every pending op in push order per slot, replaying each one that applied on the
        //    slot's order by its plates ([`Replay::Plates`]): the old engine's seats end here and every
        //    unit reseats by its plate, so a move behind a refused or cut install lands where it was
        //    asked, whatever index it was sent with.
        for s in 0..SLOT_COUNT {
            let mut order = self.slots[s].order();
            // Every unit reseats in the role its plate reads now (set at its activation), not the one
            // its last applied install seated: a former source whose plate now reads an effect (its
            // reseat as one cut here, or not pushed yet) names no place, so nothing is put behind it.
            // The live projection keeps the seated role: the old engine holds it until that reseat
            // applies.
            {
                let sm = &self.slots[s];
                order.placed.retain(|&id| sm.find(id).is_some_and(|i| sm.plates[i].source));
            }
            // The units whose install this handoff cut (`Rebuilt`): out of this engine, back at their
            // owners' resubmit.
            let mut cut: BTreeSet<UnitId> = BTreeSet::new();
            while let Some(head) = self.slots[s].pending.pop_front() {
                let latency = self.slots[s].latencies.remove(&head.op.n());
                match head.kind {
                    PendingKind::Install { token, is_reload, replaces, source, .. } => {
                        // The boxes this handoff collected, else what was filed for this op before
                        // its `Seat` drained (kept even if the owner already released).
                        let received = table.take_received(head.op.n());
                        table.clear_install_op(token, head.op.n());
                        let left = ret_info.get(&head.op.n()).copied().or(received);
                        match left {
                            Some((Left::Refused(why), _)) => {
                                self.record_settled(table, head.op, OpState::Refused(why));
                                if is_reload && table.fail_reload(token) {
                                    if let Some(pos) = self.slots[s].find(head.unit) {
                                        let plate = &mut self.slots[s].plates[pos];
                                        plate.reloading = false;
                                        plate.held = false;
                                        plate.reload_plugin = None;
                                        plate.reload_activated = None;
                                        if plate.seated_in_engine && plate.state != PlateState::Leaving {
                                            plate.state = if plate.parked { PlateState::Failed } else { PlateState::Seated };
                                        }
                                        rev_bump |= !plate.legacy;
                                    }
                                }
                            }
                            Some((Left::Unsent, _)) | None => {
                                self.record_settled(table, head.op, OpState::Rebuilt);
                                cut.insert(head.unit);
                            }
                            Some((Left::Evicted | Left::Removed | Left::Withdrawn | Left::Replaced, bypassed)) => {
                                self.record_settled(table, head.op, OpState::Applied);
                                order.apply(head.unit, &head.kind, Replay::Plates);
                                if is_reload {
                                    table.promote_reload(token);
                                    self.slots[s].retarget_pending_remove(head.unit, token);
                                }
                                if let Some(old_id) = replaces {
                                    if old_id != head.unit {
                                        if let Some(old_pos) = self.slots[s].find(old_id) {
                                            rev_bump |= !self.slots[s].plates[old_pos].legacy;
                                            self.slots[s].plates.remove(old_pos);
                                        }
                                        replaced_other_ids.push(old_id);
                                    }
                                }
                                if let Some(pos) = self.slots[s].find(head.unit) {
                                    let plate = &mut self.slots[s].plates[pos];
                                    if is_reload {
                                        if let Some(p) = plate.reload_plugin.take() {
                                            plate.plugin = Some(p);
                                        }
                                        if let Some(a) = plate.reload_activated.take() {
                                            plate.name = a.name;
                                            plate.source = a.source;
                                            plate.latency = a.latency;
                                        }
                                        plate.reloading = false;
                                    }
                                    plate.bypass = bypassed;
                                    plate.seat(latency.unwrap_or(0));
                                    rev_bump |= !plate.legacy;
                                }
                                // The old engine applied it (its idle service, before the eviction):
                                // it seated, as an answered install does, and ends what that ends, once
                                // the returned boxes are filed (below).
                                if source && !is_reload {
                                    let older = self.take_older_sources_out_of_engine(s, head.unit, table);
                                    rev_bump |= !older.is_empty();
                                    older.iter().for_each(|&old_id| order.drop_plate(old_id));
                                    replaced_other_ids.extend(older);
                                }
                            }
                        }
                    }
                    PendingKind::Remove { owner_token } => {
                        self.record_settled(table, head.op, OpState::Applied);
                        order.apply(head.unit, &head.kind, Replay::Plates);
                        if let Some(pos) = self.slots[s].find(head.unit) {
                            rev_bump |= !self.slots[s].plates[pos].legacy;
                            self.slots[s].plates.remove(pos);
                        }
                        if head.op.install() != 0 {
                            table.note_remove_settled(head.op.install(), head.op.n(), OpState::Applied);
                        }
                        if let Some(tok) = owner_token {
                            removed_owners.insert(tok);
                            removed_finish.push(tok);
                        }
                    }
                    PendingKind::Withdraw => {
                        self.record_settled(table, head.op, OpState::Applied);
                    }
                    PendingKind::Exchange { ref into, ref out, gain } => {
                        // It went whole one way: the first new unit's box says which, an empty chain's old ones.
                        let state = match into.first() {
                            Some(first) => match ret_info.get(&first.op.n()).copied().or(table.take_received(first.op.n())) {
                                Some((Left::Refused(why), _)) => OpState::Refused(why),
                                Some((Left::Unsent, _)) | None => OpState::Rebuilt,
                                Some(_) => OpState::Applied,
                            },
                            None if returned.iter().any(|(_, r)| out.contains(&r.id) && matches!(r.left, Left::Removed)) => OpState::Applied,
                            None => OpState::Rebuilt,
                        };
                        self.record_settled(table, head.op, state);
                        self.settle_arrivals(into, state, table);
                        if state == OpState::Applied {
                            order.apply(head.unit, &head.kind, Replay::Plates);
                            self.land_exchange(s, into, out, gain, table);
                            exchanged.extend(out);
                        } else {
                            kept.extend(out);
                        }
                    }
                    PendingKind::Move { ref to_plate, .. } => {
                        // Judged as the engine judges a move, at the seat index its plate's target
                        // gives here, not its `to_engine`: that index counted an install queued ahead of
                        // it, which this handoff may have cut (`Rebuilt`, never seated here).
                        let (_, to) = order.target(head.unit, to_plate);
                        let role = order.seats.first().is_some_and(|&(_, src)| src);
                        let refusal = match order.seat(head.unit) {
                            Some(pos) if pos != to && (order.seats[pos].1 || (to == 0 && role)) => Some(lf_engine::SeatRefusal::Placement),
                            Some(_) => None,
                            // Its install, queued ahead of it, was cut by this handoff: the engine would
                            // have seated it and then moved it, and it reseats where its plate stands, so
                            // the move holds by its plate alone. One the engine would refuse still is: a
                            // source off the head, an effect ahead of a source.
                            None if cut.contains(&head.unit) => {
                                let source = self.slots[s].find(head.unit).is_some_and(|i| self.slots[s].plates[i].source);
                                ((source && to != 0) || (!source && to == 0 && role)).then_some(lf_engine::SeatRefusal::Placement)
                            }
                            None => Some(lf_engine::SeatRefusal::Unknown),
                        };
                        match refusal {
                            // An applied move takes its plate to `to_plate`, as its `Seat` would
                            // (`on_seat`): past a plate with no seat in this engine too (one reseating,
                            // parked or failed), where the seats' order alone could not place it.
                            None => {
                                self.record_settled(table, head.op, OpState::Applied);
                                order.apply(head.unit, &head.kind, Replay::Plates);
                            }
                            Some(why) => self.record_settled(table, head.op, OpState::Refused(why)),
                        }
                        if let Some(pos) = self.slots[s].find(head.unit) {
                            let plate = &mut self.slots[s].plates[pos];
                            plate.held = false;
                            rev_bump |= !plate.legacy;
                        }
                    }
                }
            }
            rev_bump |= self.slots[s].arrange(&order.plates);
        }

        // Rule 4: end every reload still in flight (not promoted by step 1).
        for (slot, id) in table.cancel_in_flight_reloads() {
            self.cancel_reloading(slot, id);
        }

        // 2. File every returned box into its row's mailbox (by install token) and record applied
        //    bypass on its plate where the box came back evicted/withdrawn for the active row.
        for (slot, ret) in returned {
            let is_pending_remove = removed_owners.contains(&ret.token);
            let update_bypass = matches!(ret.left, Left::Evicted | Left::Withdrawn)
                && !is_pending_remove
                && !table.is_superseded(ret.token);
            if update_bypass {
                if let Some(pos) = self.slots[slot].find(ret.id) {
                    let plate = &mut self.slots[slot].plates[pos];
                    if plate.bypass != ret.bypassed {
                        plate.bypass = ret.bypassed;
                        rev_bump |= !plate.legacy;
                    }
                }
            }
            table.file_returned_rebuild(slot, ret, is_pending_remove);
        }

        // Settle any pending removal or different-id replacement whose box was already out of the
        // engine before this handoff (and therefore did not come back in `returned` above).
        for tok in removed_finish {
            table.finish_remove(tok);
        }
        for old_id in replaced_other_ids {
            table.finish_replaced(old_id, false);
        }
        for old_id in exchanged {
            table.finish_replaced(old_id, true);
        }
        table.keep_tones(&kept, false);

        // 3. Transition every remaining plate to the new (empty) engine.
        for s in 0..SLOT_COUNT {
            for plate in &mut self.slots[s].plates {
                let was_seated = plate.seated_in_engine;
                plate.seated_in_engine = false;
                plate.held = false;
                if plate.parked {
                    // A withdrawn seat with no row re-activating (parked) becomes `failed`, no seat.
                    plate.parked = false;
                    plate.withdrawn = false;
                    plate.state = PlateState::Failed;
                    plate.reseating_since = None;
                    rev_bump |= !plate.legacy;
                } else if plate.is_failed_add() {
                    // Stays failed, no seat.
                } else if was_seated || plate.reseating_since.is_some() || table.has_active_row(plate.id) {
                    plate.withdrawn = false;
                    if plate.state == PlateState::Waiting {
                        plate.state = PlateState::Loading;
                    }
                    // Keep the earliest deadline if it was already reseating across a second rebuild?
                    // Fresh swap gives each unit `GATE_DEADLINE` after this swap.
                    plate.reseating_since = Some(now);
                    rev_bump |= !plate.legacy;
                }
            }
        }

        if rev_bump {
            self.bump_rev();
        }
    }

    /// Expire any reseating or withdrawn plate that was not re-submitted within `deadline`:
    /// its plate reads `failed`, and its id is returned so the gate drops and counts its commands.
    pub(crate) fn expire_reseats(&mut self, now: Instant, deadline: Duration) -> Vec<UnitId> {
        let now = self.now(now);
        let mut expired = Vec::new();
        let mut rev_bump = false;
        for s in 0..SLOT_COUNT {
            let pending_installs: BTreeSet<UnitId> = self.slots[s]
                .pending
                .iter()
                .filter(|p| matches!(p.kind, PendingKind::Install { .. }))
                .map(|p| p.unit)
                .collect();
            for plate in &mut self.slots[s].plates {
                if let Some(since) = plate.reseating_since {
                    if (!plate.seated_in_engine || plate.withdrawn)
                        && !pending_installs.contains(&plate.id)
                        && now.saturating_duration_since(since) >= deadline
                    {
                        plate.reseating_since = None;
                        plate.state = PlateState::Failed;
                        plate.error = Some("unit did not reseat in time".to_string());
                        expired.push(plate.id);
                        if !plate.legacy {
                            rev_bump = true;
                        }
                    }
                }
            }
        }
        if rev_bump {
            self.bump_rev();
        }
        expired
    }

    /// Restart the reseat clock at `now` of every plate that reseats (`reseating_since` set) and whose
    /// owner has its box (`returned`), for [`Model::expire_reseats`]: the first engine after an interval
    /// with none (`unit_host::begin_first_engine`, which a JACK host takes after a device fault) gives each
    /// owner its whole deadline from the engine it can resubmit to, not from the rebuild that left none. A
    /// plate whose box stayed in a leaked engine keeps its deadline: nothing will resubmit it. A plate
    /// reseats only after an engine of its own, so where the first engine is the process's first
    /// (Windows) none does and this changes nothing.
    pub(crate) fn restamp_reseats(&mut self, now: Instant, returned: impl Fn(UnitId) -> bool) {
        let now = self.now(now);
        for plate in self.slots.iter_mut().flat_map(|s| s.plates.iter_mut()) {
            if plate.reseating_since.is_some() && returned(plate.id) {
                plate.reseating_since = Some(now);
            }
        }
    }

    /// Whether a plate of `kind` is reseating ([`GateStatus::Reseating`]): a `Toggle::Units(kind)` waits
    /// in the gate until none is, so it switches every unit of its kind once each is back.
    pub(crate) fn kind_reseating(&self, kind: UnitKind) -> bool {
        self.slots.iter().flat_map(|s| &s.plates).any(|p| p.kind == kind && !p.legacy && self.unit_gate_status(p.id) == GateStatus::Reseating)
    }

    pub(crate) fn unit_gate_status(&self, id: UnitId) -> GateStatus {
        let Some((slot, plate)) = self.find_plate(id) else {
            return GateStatus::Gone;
        };
        let has_pending_install = self.has_pending_install(slot, id);
        if plate.parked && !has_pending_install {
            return GateStatus::Gone;
        }
        if self.has_pending_withdraw(slot, id) || has_pending_install {
            return GateStatus::Reseating;
        }
        if plate.withdrawn {
            return if plate.reseating_since.is_some() {
                GateStatus::Reseating
            } else {
                GateStatus::Gone
            };
        }
        if plate.seated_in_engine {
            GateStatus::Seated
        } else if plate.reseating_since.is_some() {
            GateStatus::Reseating
        } else {
            GateStatus::Gone
        }
    }
}

/// The model's snapshot for the feed: `FeedDrain` carries it, read in the same `settings` + `ends`
/// acquisition as the events.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct ChainRev {
    /// The model generation it was read at (`Model::snapshot_for`).
    pub generation: u64,
    pub rev: u64,
    pub chains: Arc<[ChainState; SLOT_COUNT]>,
}

/// The engine events a wait drained for itself while the feed was stale (`EngineHost::wait_op`), for
/// the feed to send. Tagged by generation and cleared at a swap; filled only when no drain ran for
/// [`STASH_AFTER`] (so never beside a ticking feed). Every event is projected into settings and the
/// model as it leaves the ring, once. Past [`STASH_LEN`] it drops the oldest and latches `lost` (the
/// feed sends a reset).
pub(crate) struct Stash {
    pub(crate) generation: u64,
    pub(crate) events: VecDeque<Event>,
    pub(crate) lost: bool,
    last_feed_drain: Option<Instant>,
}

impl Stash {
    pub(crate) fn new() -> Stash {
        Stash {
            generation: 0,
            events: VecDeque::new(),
            lost: false,
            last_feed_drain: None,
        }
    }

    pub(crate) fn reset(&mut self, generation: u64) {
        self.generation = generation;
        self.events.clear();
        self.lost = false;
    }

    pub(crate) fn mark_feed_drain(&mut self, now: Instant) {
        self.last_feed_drain = Some(now);
    }

    pub(crate) fn is_stale(&self, now: Instant) -> bool {
        self.last_feed_drain.is_none_or(|last| now.saturating_duration_since(last) >= STASH_AFTER)
    }

    pub(crate) fn push(&mut self, generation: u64, event: Event) {
        if self.generation != generation {
            self.reset(generation);
        }
        if self.events.len() >= STASH_LEN {
            self.events.pop_front();
            self.lost = true;
        }
        self.events.push_back(event);
    }
}

/// [`Stash`]'s bound (`Core::stash`).
pub(crate) const STASH_LEN: usize = 4096;
/// How long without a feed drain before a wait drains for itself.
pub(crate) const STASH_AFTER: Duration = Duration::from_millis(250);

impl UnitSpec {
    /// The host's [`Spec`] and the bypass it asks for; Err for a plugin without its `plugin` (or with
    /// built-in `params`), or a built-in with a `plugin`.
    pub fn into_spec(self) -> Result<(Spec, bool), String> {
        let Self { kind, plugin, params, bypass } = self;
        match kind {
            UnitKind::Plugin => {
                if params.is_some() {
                    return Err("plugin unit spec must not carry built-in params".to_string());
                }
                let plugin = plugin.ok_or_else(|| "plugin unit spec requires a plugin".to_string())?;
                Ok((Spec::Plugin(plugin), bypass))
            }
            kind => {
                if plugin.is_some() {
                    return Err(format!("built-in unit spec ({kind:?}) must not carry a plugin"));
                }
                Ok((Spec::Builtin { kind, params: params.map_or_else(Vec::new, |p| p.0) }, bypass))
            }
        }
    }
}
