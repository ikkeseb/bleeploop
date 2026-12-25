//! OWNS: a plugin's owner thread (threads and gotchas: `src-tauri/AGENTS.md`): the
//! load API (`load_unit`), the caller handle (`UnitOwner`), and the
//! owner loop (`serve_unit`) every plugin format runs through (`owned_plugin.rs`). Each plugin gets its own
//! thread (`lf-{format}-unit-{id}`) that loads the `!Send` plugin, hands its `Send` unit to the
//! engine through [`UnitHost`], pumps Win32 messages, serves requests, keeps and retires its tone,
//! and tears it down in order.
//!
//! Never drops a unit box that may still live in the engine (`abandon` + `std::mem::forget`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU8,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clack_host::entry::PluginEntry;
use lf_engine::{SeatRefusal, UnitId, UnitProcessor};
use lf_rig::Retry;
use rtrb::{Consumer, Producer, RingBuffer};

use super::super::editor_window::{pump_thread_messages, wait_for_input};
use super::super::state::ParamDesc;
use super::super::tone::{Saved, ToneBinding, ToneKeeper};
use super::owned_plugin::{
    keep_tone, own, report_faults, Editor, PluginEvent, EventSink, Loaded, OwnedPlugin, PluginFormat, Reported,
    Restore, Setup,
};
use super::{
    owner_request_5s, publish_param_ids, take_uncancelled, OwnerRequest, ParamEvent, ParamIds, EVENT_RING_CAP,
};
use crate::engine_io::unit_host::{Activated, Back, Op, OpState, SubmitError, Terms, UnitHost};

/// How long an owner round trip with a typed reply waits, like the live commands. (Tests wait 30 s: the render
/// thread of a `TestDevice` can starve for 2 s on a loaded machine.)
const ASK_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 30 } else { 5 });

/// How long a session import waits for the seated plugin's waiting change. One not saved by then stays waiting
/// (`ToneKeeper::poll`), so a busy plugin holds no import up.
const SAVE_WAITING_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 30 } else { 1 });

/// The owner's poll while no hosted editor is open: plugin callbacks, restarts and evictions are
/// serviced within this.
const OWNER_POLL: Duration = Duration::from_millis(20);

/// How long a request waits for a plugin between two layouts to settle ([`next_request`]): several restarts,
/// and far inside its caller's own wait. (The tests' as [`ASK_TIMEOUT`]'s.)
const LAYOUT_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 1 });

/// How long a load waits for its owner's first answer ([`load_wait`]).
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// Bound for a stopping owner to collect a unit box already on its way back from the engine before
/// declaring it abandoned (as long as `chain_cmds::REMOVE_TIMEOUT` outside the tests).
const STOP_RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// The answer of a load whose setup outlasted its wait before it claimed: the owner may still be in
/// plugin code (its plugin file's editor affinity is leaked, `Chains`).
pub(crate) const SETUP_TIMEOUT: &str = "plugin setup timed out";

#[cfg(test)]
thread_local! {
    /// A test's own bound for the two load waits ([`set_load_wait`]), read on the loading thread.
    static LOAD_WAIT: std::cell::Cell<Duration> = const { std::cell::Cell::new(LOAD_TIMEOUT) };
}

/// How long a load waits for its owner's first answer, and once more after the owner claimed it.
fn load_wait() -> Duration {
    #[cfg(test)]
    return LOAD_WAIT.with(std::cell::Cell::get);
    #[cfg(not(test))]
    LOAD_TIMEOUT
}

/// Test-only: this thread's loads wait `wait` in place of [`LOAD_TIMEOUT`] (a setup timeout and an
/// unanswered add without 15 s waits).
#[cfg(test)]
pub(crate) fn set_load_wait(wait: Duration) {
    LOAD_WAIT.with(|w| w.set(wait));
}

/// [`ExitLatch`]'s states.
const EXIT_UNSET: u8 = 0;
const EXIT_SET: u8 = 1;
/// The owner left a unit box in the engine ([`ExitLatch::abandon`]): never set.
const EXIT_ABANDONED: u8 = 2;

/// Whether a load attempt's code has ended (D5, D6): set means no code of that attempt can run any
/// more, neither its owner's nor its plugin's in the engine. Set by the owner thread's last drop, after
/// its plugin's release; never set when the owner leaves a unit box the engine still holds (the plugin
/// stays loaded and may still process). A set read too early would let the restore drop the attempt from
/// the crash marker; an unset one only keeps it there longer, so when in doubt it stays unset. `Chains`
/// registers it per install token at the mint and hands it to the owner ([`hand_exit`]); an add answers
/// with it, and `Chains::exited` reads it later. Cloned freely, read from any thread.
#[derive(Clone, Debug, Default)]
pub(crate) struct ExitLatch(Arc<AtomicU8>);

impl ExitLatch {
    /// Unset: an owner is about to run ([`ExitLatch::guard`] goes to its thread).
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Already set: no owner ran.
    pub(crate) fn ended() -> Self {
        Self(Arc::new(AtomicU8::new(EXIT_SET)))
    }

    pub(crate) fn is_set(&self) -> bool {
        self.0.load(Acquire) == EXIT_SET
    }

    /// Set it now: no owner ran with it (a refusal before the owner's spawn). Never undoes an abandon.
    pub(crate) fn end(&self) {
        let _ = self.0.compare_exchange(EXIT_UNSET, EXIT_SET, Release, Relaxed);
    }

    /// The owner leaks a unit box the engine still holds: the latch never sets, its guard's drop
    /// included.
    pub(crate) fn abandon(&self) {
        self.0.store(EXIT_ABANDONED, Release);
    }

    /// The guard an owner thread holds first and drops last: its drop (a return or an unwind) sets the
    /// latch unless the owner abandoned its unit. A thread that never starts drops it with its closure.
    pub(crate) fn guard(&self) -> ExitGuard {
        ExitGuard(self.clone())
    }
}

/// Sets its [`ExitLatch`] when dropped (unless abandoned).
pub(crate) struct ExitGuard(ExitLatch);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.0.end();
    }
}

thread_local! {
    /// On an add's thread: the latch `Chains` registered at the mint, for the owner [`spawn_owner`]
    /// spawns next ([`hand_exit`]).
    static HANDED_EXIT: RefCell<Option<ExitLatch>> = const { RefCell::new(None) };
    /// On a unit owner's thread: its own latch, which [`abandon_in_engine`] abandons.
    static OWN_EXIT: RefCell<Option<ExitLatch>> = const { RefCell::new(None) };
}

/// Hand `exit` to the owner the next [`load_unit`] on this thread spawns, so the latch `Chains` keeps
/// for the attempt from its mint on is that owner's own (the opener seam takes no latch). Cleared when
/// the returned guard drops, taken or not.
pub(crate) fn hand_exit(exit: &ExitLatch) -> HandedExit {
    HANDED_EXIT.with(|h| *h.borrow_mut() = Some(exit.clone()));
    HandedExit(())
}

/// Clears a latch [`hand_exit`] handed and no owner took.
pub(crate) struct HandedExit(());

impl HandedExit {
    /// Whether an owner took the handed latch: one that did not leaves no owner to set it.
    pub(crate) fn taken(&self) -> bool {
        HANDED_EXIT.with(|h| h.borrow().is_none())
    }
}

impl Drop for HandedExit {
    fn drop(&mut self) {
        HANDED_EXIT.with(|h| h.borrow_mut().take());
    }
}

/// Who refused a unit's add, by D5's classes (`lf_rig::AddFail`): what an owner answers with its `why`
/// and `Chains` maps onto `AddFail` with the attempt's token and its owner's [`ExitLatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailClass {
    /// Refused before the plugin's code ran (no engine: [`Retry::Device`]; the binary gone since the
    /// scan or an id no plugin of its format can have: [`Retry::Launch`]); also no engine after the load,
    /// answered once the owner had ended, so nothing is left to wait for.
    Host(Retry),
    /// A host add's unit came out a source while a source the player put in heads the slot (D9:
    /// `SubmitError::SourceTaken`, met at its first submit), before any seat.
    SourceTaken,
    /// The engine or the host refused the seat after the unit was built (a seat refusal, a full port,
    /// a replaced or removed unit, the host closing).
    Seat,
    /// The unit's own setup or activation failed.
    Plugin,
    /// No answer to trust: the setup outlasted its wait before it claimed, and the owner may still be
    /// in plugin code; or the owner ended without answering (a host panic), which says nothing of the
    /// plugin.
    Unresolved,
}

/// A load that failed: its reason, its class, and its owner's exit latch (as it read at the answer).
#[derive(Clone, Debug)]
pub(crate) struct LoadFail {
    pub(crate) why: String,
    pub(crate) class: FailClass,
    pub(crate) exit: ExitLatch,
}

/// An opener that answers a plain reason (the tests' fakes, the CLAP fixture's) names no owner: a setup
/// timeout reads [`FailClass::Unresolved`], anything else [`FailClass::Plugin`], the latch set. That latch
/// is no owner's: `Chains` keeps the one it handed at the mint over it while that one is unset (an owner
/// that took it may still run).
impl From<String> for LoadFail {
    fn from(why: String) -> Self {
        let class = if why == SETUP_TIMEOUT { FailClass::Unresolved } else { FailClass::Plugin };
        LoadFail { why, class, exit: ExitLatch::ended() }
    }
}

/// An owner's first answer: the install's, or its failure with its class.
pub(crate) type First = Result<Answer, (FailClass, String)>;

/// Settles a load whose caller's bound runs out as the owner's setup ends: the owner claims the load
/// before its unit goes in, the caller abandons it on its timeout, and only the first of the two
/// holds. A claimed load stands (its caller waits for the report, a step away); an abandoned one
/// never installs. So a load that failed on its bound leaves no unit behind in the slot it frees.
#[derive(Default)]
pub(super) struct LoadClaim(AtomicU8);

impl LoadClaim {
    const OPEN: u8 = 0;
    const CLAIMED: u8 = 1;
    const ABANDONED: u8 = 2;

    /// The owner, before the install: false when the caller has given up (the load is cancelled).
    pub(super) fn claim(&self) -> bool {
        self.0.compare_exchange(Self::OPEN, Self::CLAIMED, AcqRel, Acquire).is_ok()
    }

    /// The caller, on its timeout: false when the owner has claimed the load first.
    pub(super) fn abandon(&self) -> bool {
        self.0.compare_exchange(Self::OPEN, Self::ABANDONED, AcqRel, Acquire).is_ok()
    }
}

/// How a unit's initial install settled, returned by `spawn_unit` / `load_unit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The install applied in the engine.
    Seated { name: String, tone: Option<Restore> },
    /// Held in the slot's port (or queued behind a held message) until a capture ends.
    Waiting { name: String, tone: Option<Restore> },
    /// The owner claimed the load and submitted the unit, and the engine had not answered within
    /// the second wait; the owner serves on (caller-only: the owner never sends this).
    Unanswered,
}

/// A caller's last say on a load ([`load_unit_gated`]): called once, on the owner thread, after the
/// owner's own checks (a device, the plugin's file and id) and right before the plugin's first code;
/// false refuses the load there ([`LOAD_CANCELLED`], `Host` with [`Retry::Launch`]), and none of the
/// plugin's code runs. The rig restore's start gate (`engine_io/rig/restore.rs`).
pub(crate) type LoadGate = Box<dyn FnOnce() -> bool + Send>;

/// The refusal of a load its [`LoadGate`] cancelled.
const LOAD_CANCELLED: &str = "the app closed before the plugin's load started";

/// What a chain-unit owner thread starts with.
pub(super) struct UnitCtx {
    pub(super) unit: UnitHost,
    pub(super) running: Arc<AtomicBool>,
    /// Claimed before the unit is submitted (`LoadClaim`).
    pub(super) claim: Arc<LoadClaim>,
    pub(super) requests: Receiver<OwnerRequest>,
    /// The unit's end of the parameter event ring.
    pub(super) params: Consumer<ParamEvent>,
    /// The ring's producer, for a VST3 editor's `performEdit` (the handle holds the same one).
    pub(super) params_tx: Arc<Mutex<Producer<ParamEvent>>>,
    pub(super) param_ids: ParamIds,
    pub(super) sink: EventSink,
    /// The main window's HWND (0 = none): a floating CLAP editor's transient parent.
    pub(super) editor_parent: usize,
    /// Capacity-1 reply channel (`ready_channel`): carries the install's first answer
    /// (`Seated`/`Waiting`) or its error and its class before seating without blocking the owner.
    pub(super) ready: SyncSender<First>,
    /// The plugin's tone: restored at load, saved on edits/requests/teardown, retired on removal.
    pub(super) tone: ToneKeeper,
    /// Set once the plugin loads (before `claim`), so `UnitOwner::name` works even on `Unanswered`.
    pub(super) shared_name: Arc<OnceLock<String>>,
    /// Passed right before the plugin's first code ([`LoadGate`]); `None`: the load is not gated.
    pub(super) load_gate: Option<LoadGate>,
}

/// Capacity-1 first-answer channel so the owner's `try_send` never blocks waiting on its caller.
pub(super) fn ready_channel() -> (SyncSender<First>, Receiver<First>) {
    std::sync::mpsc::sync_channel(1)
}

/// Where the owner's unit box stands relative to the engine.
enum Seat<U> {
    /// Held by the owner and owed a seat (initial load, `Withdrawn`, `Evicted`, `Stale`/`PortFull`/
    /// `Behind`/`NoEngine`, or a parked unit woken by a restart). `activated_at` is `Some(terms)` only when
    /// the unit is already activated at those exact terms and has not returned from the engine or
    /// been asked to restart since.
    Owed { unit: Box<U>, activated_at: Option<Terms> },
    /// Submitted to the engine; `op` is the install port message being polled.
    Installing { op: Op },
    /// Applied in the engine.
    Seated,
    /// Withdrawal sent (`UnitHost::withdraw`); `op` is polled each turn so an idle engine still
    /// services it, while the unit box stays in the engine until `Back::Withdrawn` (or
    /// `Evicted`/`Removed`/`Superseded`) arrives.
    Withdrawing { op: Op },
    /// Out of the engine and parked (refused reseat or failed reactivate): the seat stays,
    /// `host.parked(why)` was reported. Retries on the next plugin-asked restart; ends on
    /// `Back::Dismissed` (the player's removal, or, for a source, a newer source seating in its slot).
    Parked { unit: Box<U> },
    /// Out of the engine while the host is closing (`SubmitError::Closing`): kept in hand with no
    /// retry until shutdown releases it.
    Closing { unit: Box<U> },
    /// Out of the engine while a removal is pending or settled (`SubmitError::Removing`): kept in
    /// hand with no further `submit` until `Back::Dismissed`/`Back::Removed` (or shutdown) arrives.
    Removing { unit: Box<U> },
    /// Transient placeholder while moving the unit box across `reactivate`/`submit`.
    InTransit,
}

impl<U> Seat<U> {
    fn take_unit(&mut self) -> Option<Box<U>> {
        match std::mem::replace(self, Seat::InTransit) {
            Seat::Owed { unit, .. } | Seat::Parked { unit } | Seat::Closing { unit } | Seat::Removing { unit } => {
                Some(unit)
            }
            other => {
                *self = other;
                None
            }
        }
    }
}

/// Why the owner's serving loop ended.
enum Exit<U> {
    /// `running` cleared or the request channel disconnected.
    Stopped,
    /// `Back::Removed` (`retire = true`) or `Back::Superseded` (`retire = false`) arrived.
    Returned { unit: Box<U>, retire: bool },
    /// `Back::Dismissed` arrived (the seat was removed while its box was out of the engine).
    Dismissed,
    /// Refused or fatally failed before ever seating.
    FailedBeforeSeat { unit: Option<Box<U>>, why: String, class: FailClass },
}

/// Why the engine refused a seat, for the player.
pub(crate) fn refusal_reason(why: SeatRefusal) -> String {
    match why {
        SeatRefusal::Full => "the chain already seats the maximum number of units (Full)".to_string(),
        SeatRefusal::Latency => "the chain latency exceeds the maximum allowed (Latency)".to_string(),
        SeatRefusal::Id => "the unit id is invalid or already seated (Id)".to_string(),
        SeatRefusal::Placement => "the unit cannot be placed at that position in the chain (Placement)".to_string(),
        SeatRefusal::Unknown => "the engine refused the unit (Unknown)".to_string(),
    }
}

/// Why a submit sent nothing, for the player.
pub(crate) fn submit_error_reason(err: SubmitError) -> String {
    match err {
        SubmitError::Stale => "engine terms changed before submit".to_string(),
        SubmitError::PortFull => "the slot's engine port is full".to_string(),
        SubmitError::Superseded => "the unit was superseded before seating".to_string(),
        SubmitError::Replaced => "a newer source replaced this unit".to_string(),
        SubmitError::Behind => "a newer source is queued ahead of this unit".to_string(),
        SubmitError::Refused(why) => refusal_reason(why),
        // `UnitHost::submit_before`'s alone, which only a built-in's owner calls.
        SubmitError::Late => "built-in unit could not submit before timeout".to_string(),
        SubmitError::Removing => "the unit is being removed".to_string(),
        SubmitError::Reloading => "the unit is reloading".to_string(),
        SubmitError::Closing => "the audio host is closing".to_string(),
        SubmitError::NoEngine => "no audio device is open".to_string(),
        SubmitError::SourceTaken => SOURCE_TAKEN.to_string(),
    }
}

/// Why a host add's source is not seated (D9, `SubmitError::SourceTaken`).
pub(crate) const SOURCE_TAKEN: &str = "a source the player put in heads the slot; a restore never replaces it";

fn send_answer(ready: &mut Option<SyncSender<First>>, slot: usize, id: UnitId, answer: Answer) {
    if let Some(tx) = ready.take() {
        if tx.try_send(Ok(answer)).is_err() {
            log::info!("[plugin_host] engine slot {slot} unit {id}: install answered after caller moved on; serving on");
        }
    }
}

/// Poll the plugin for a restart request and act on (or remember) it against `seat`.
fn note_restart<P: OwnedPlugin>(
    host: &UnitHost,
    plugin: &mut P,
    seat: &mut Seat<P::Unit>,
    pending_restart: &mut Option<String>,
) {
    if matches!(seat, Seat::Parked { .. }) && host.asked_again() {
        *pending_restart = Some("a new device".to_string());
    }
    if let Some(why) = plugin.take_restart() {
        log::info!(
            "[plugin_host] engine slot {} unit {}: plugin requested restart ({why})",
            host.slot(),
            host.id()
        );
        *pending_restart = Some(why);
    }
    // A take holds a return at another latency to its end (`docs/unit-contract.md` § 7), so the withdrawal
    // waits for it too and the unit plays on as it is. One between two layouts plays nothing: it goes now.
    let waits = pending_restart.is_some() && matches!(seat, Seat::Seated) && !plugin.between_layouts() && host.take_runs();
    if !waits {
        apply_pending_restart(host, seat, pending_restart);
    }
}

/// Act on a pending restart request against the current `seat`.
fn apply_pending_restart<U>(host: &UnitHost, seat: &mut Seat<U>, pending_restart: &mut Option<String>) {
    let Some(why) = pending_restart.as_deref() else {
        return;
    };
    let slot = host.slot();
    let id = host.id();
    match seat {
        Seat::Seated => match host.withdraw() {
            Ok(op) => {
                *seat = Seat::Withdrawing { op };
                *pending_restart = None;
            }
            Err(SubmitError::PortFull | SubmitError::Reloading | SubmitError::Behind) => {
                // Keep pending_restart set and retry `withdraw()` on the next turn.
            }
            Err(SubmitError::Stale) => {
                log::info!(
                    "[plugin_host] engine slot {slot} unit {id}: dropping restart ({why}); engine rebuilt (eviction will reactivate)"
                );
                *pending_restart = None;
            }
            Err(
                err @ (SubmitError::Superseded
                | SubmitError::Replaced
                | SubmitError::Removing
                | SubmitError::Closing
                | SubmitError::NoEngine
                | SubmitError::Refused(_)
                | SubmitError::Late
                // A submit's answer only; `withdraw` never gives it.
                | SubmitError::SourceTaken),
            ) => {
                log::info!(
                    "[plugin_host] engine slot {slot} unit {id}: dropping restart ({why}); withdraw refused ({err:?})"
                );
                *pending_restart = None;
            }
        },
        Seat::Installing { .. } => {
            // Staged for an exchange: the box comes back, and the next turn activates it again. Else the op
            // is in flight: remember the restart and withdraw once seated.
            if host.return_staged() {
                *pending_restart = None;
            }
        }
        Seat::Withdrawing { .. } => {
            // Already withdrawing: the upcoming `Back::Withdrawn` will reactivate with latest state.
            *pending_restart = None;
        }
        Seat::Owed { activated_at, .. } => {
            *activated_at = None;
            *pending_restart = None;
        }
        Seat::Parked { .. } => {
            if let Seat::Parked { unit } = std::mem::replace(seat, Seat::InTransit) {
                log::info!("[plugin_host] engine slot {slot} unit {id}: retrying parked unit on restart ({why})");
                *seat = Seat::Owed { unit, activated_at: None };
            }
            *pending_restart = None;
        }
        Seat::Closing { .. } | Seat::Removing { .. } | Seat::InTransit => {
            *pending_restart = None;
        }
    }
}

/// The next of `waiting` to serve: the oldest. While the plugin is between two layouts (`settling`) that is one
/// that waited out [`LAYOUT_WAIT`], since a plugin may report a new layout at every idle call; an editor's
/// close goes ahead, unless an open is queued before it.
fn next_request(waiting: &mut VecDeque<(Instant, OwnerRequest)>, settling: bool) -> Option<OwnerRequest> {
    let mut at = 0;
    if settling && waiting.front()?.0.elapsed() < LAYOUT_WAIT {
        at = waiting.iter().position(|(_, r)| matches!(r, OwnerRequest::OpenEditor(..) | OwnerRequest::CloseEditor(..)))?;
        if matches!(waiting[at].1, OwnerRequest::OpenEditor(..)) {
            return None;
        }
    }
    waiting.remove(at).map(|(_, request)| request)
}

/// Submit the unit held in `Seat::Owed`: with `host.terms()` present, reactivate at them unless
/// already activated at those exact terms (a box from the engine always has `activated_at: None`),
/// publish `host.activated(..)`, and call `host.submit(unit, fresh)`.
fn submit_owed<P: OwnedPlugin>(
    host: &UnitHost,
    plugin: &mut P,
    name: &str,
    seat: &mut Seat<P::Unit>,
    ever_seated: bool,
    answering_caller: bool,
) -> Option<Exit<P::Unit>> {
    let (mut unit, mut activated_at) = match std::mem::replace(seat, Seat::InTransit) {
        Seat::Owed { unit, activated_at } => (unit, activated_at),
        other => {
            *seat = other;
            return None;
        }
    };

    // No engine after the plugin loaded (here and at `submit`'s `NoEngine` below) stays
    // `Host(Retry::Device)` (D5), not `Seat`: this owner answers as its last act (the caller joins it, its
    // latch set), so no code of the load runs any more, and the useful outcome is the retry in this
    // process once a device runs, under the same id.
    let Some(fresh) = host.terms() else {
        if !ever_seated && answering_caller {
            return Some(Exit::FailedBeforeSeat {
                unit: Some(unit),
                why: "no audio device is open".to_string(),
                class: FailClass::Host(Retry::Device),
            });
        }
        *seat = Seat::Owed { unit, activated_at };
        return None;
    };

    if activated_at != Some(fresh) {
        match plugin.reactivate(unit, fresh) {
            Ok(rearmed) => {
                let info = rearmed.info();
                host.activated(Activated {
                    name: name.to_string(),
                    source: info.source,
                    latency: info.latency,
                });
                unit = rearmed;
                activated_at = Some(fresh);
            }
            Err((returned, why)) => {
                if !ever_seated {
                    return Some(Exit::FailedBeforeSeat { unit: Some(returned), why, class: FailClass::Plugin });
                }
                // Another device came meanwhile: its terms are the ones to ask at.
                if host.terms().is_some_and(|now| now != fresh) {
                    *seat = Seat::Owed { unit: returned, activated_at: None };
                    return None;
                }
                log::warn!(
                    "[plugin_host] engine slot {} unit {}: reactivate failed ({why}); parking",
                    host.slot(),
                    host.id()
                );
                host.parked(why);
                *seat = Seat::Parked { unit: returned };
                return None;
            }
        }
    }

    match host.submit(unit, fresh) {
        Ok(op) => {
            *seat = Seat::Installing { op };
            None
        }
        // A full port keeps this install's place (`UnitHost::submit`): the retry enters before any
        // later edit on the slot, whether or not the add's caller still waits. `Late` is
        // `submit_before`'s alone; retried like the rest should it ever come.
        Err((returned, SubmitError::PortFull | SubmitError::Reloading | SubmitError::Behind | SubmitError::Late)) => {
            *seat = Seat::Owed { unit: own(returned), activated_at };
            None
        }
        Err((returned, SubmitError::Refused(why))) => {
            // The host answered for the engine (an effect that came back a source behind another
            // seat, or `Full` or `Latency` judged at submit): as `Back::Refused`.
            let returned = own(returned);
            let msg = refusal_reason(why);
            if !ever_seated {
                return Some(Exit::FailedBeforeSeat { unit: Some(returned), why: msg, class: FailClass::Seat });
            }
            log::warn!(
                "[plugin_host] engine slot {} unit {}: reseat refused ({msg}); parking",
                host.slot(),
                host.id()
            );
            host.parked(msg);
            *seat = Seat::Parked { unit: returned };
            None
        }
        Err((returned, SubmitError::Stale)) => {
            *seat = Seat::Owed { unit: own(returned), activated_at: None };
            None
        }
        Err((returned, SubmitError::NoEngine)) => {
            let returned = own(returned);
            if !ever_seated && answering_caller {
                return Some(Exit::FailedBeforeSeat {
                    unit: Some(returned),
                    why: submit_error_reason(SubmitError::NoEngine),
                    class: FailClass::Host(Retry::Device),
                });
            }
            *seat = Seat::Owed { unit: returned, activated_at };
            None
        }
        Err((returned, SubmitError::Closing)) => {
            let returned = own(returned);
            if !ever_seated && answering_caller {
                // The plugin's code ran: closing now is a refusal of the seat, not of the load (D5).
                return Some(Exit::FailedBeforeSeat {
                    unit: Some(returned),
                    why: submit_error_reason(SubmitError::Closing),
                    class: FailClass::Seat,
                });
            }
            *seat = Seat::Closing { unit: returned };
            None
        }
        Err((returned, SubmitError::Removing)) => {
            *seat = Seat::Removing { unit: own(returned) };
            None
        }
        Err((returned, SubmitError::Superseded)) => Some(Exit::Returned { unit: own(returned), retire: false }),
        Err((returned, SubmitError::Replaced)) => Some(Exit::Returned { unit: own(returned), retire: true }),
        // A host add never replaces the player's source (D9). Met only before the unit's first seat
        // (`UnitHost::submit`), so `ever_seated` is false; were it not, the unit parks, as a refused reseat.
        Err((returned, SubmitError::SourceTaken)) => {
            let returned = own(returned);
            if !ever_seated {
                return Some(Exit::FailedBeforeSeat { unit: Some(returned), why: SOURCE_TAKEN.to_string(), class: FailClass::SourceTaken });
            }
            host.parked(SOURCE_TAKEN.to_string());
            *seat = Seat::Parked { unit: returned };
            None
        }
    }
}

/// End before the unit ever applied a seat: undo the files its load wrote (`ToneKeeper::undo_load`: the
/// failed plate's removal has no owner left to retire them) while the id is still reserved (so a same-id
/// add in the other slot never reads them as its own nor loses its own to this cleanup), fail the plate
/// (which frees the id), release the plugin and its unit (if held), release the reservation, and then
/// answer `Err(why)` so a caller that sees `Err` finds the plugin already gone. The id is free before
/// `plugin.release()`, which may block in foreign code: a same-id add never waits on this owner's
/// teardown (the plugin's path affinity stays held until the owner thread ends).
#[allow(clippy::too_many_arguments)]
fn fail_before_seat<P: OwnedPlugin>(
    host: UnitHost,
    mut plugin: P,
    unit: Option<Box<P::Unit>>,
    tone: &mut ToneKeeper,
    why: String,
    class: FailClass,
    ready: &mut Option<SyncSender<First>>,
    faults: &AtomicU32,
    reported: &mut u32,
) -> Result<(), String> {
    let slot = host.slot();
    if plugin.editor() != Editor::Closed {
        plugin.editor_close();
    }
    tone.undo_load();
    host.failed(why.clone());
    plugin.release(unit);
    report_faults(faults, slot, reported);
    host.release();
    if let Some(tx) = ready.take() {
        let _ = tx.try_send(Err((class, why)));
    }
    Ok(())
}

/// How an owner whose unit is out of the engine ends its tone ([`ordered_release`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToneEnd {
    /// The files stay as they are (a superseded instance; after a panic).
    Stay,
    /// The unit left for good: its tone retires into the slot's file, unless what ended it keeps it
    /// (the host's shutdown, a recall's exchange: `UnitHost::keeps_tone`).
    Retire,
    /// A load (an add's, or a reload's fresh instance) whose unit never applied a seat in any engine:
    /// nothing is saved and what the load wrote is undone (`ToneKeeper::undo_load`: a reload's redeem
    /// goes back, so the instance still seated keeps its tone), whatever the shutdown's removal decided.
    Undo,
}

/// The tone end for a unit out of the engine: [`ToneEnd::Undo`] for one that never applied a seat in
/// any engine ([`UnitHost::ever_applied`]), else retire or not as the terminal `Back` said. A unit that
/// applied keeps its tone's end even when it left before its owner's first answer: it played, and a
/// reload's promotion makes it the id's unit.
fn tone_end(host: &UnitHost, retire: bool) -> ToneEnd {
    if !host.ever_applied() {
        ToneEnd::Undo
    } else if retire {
        ToneEnd::Retire
    } else {
        ToneEnd::Stay
    }
}

/// Ordered release once the unit is out of the engine (or none is held after `Dismissed`): close any
/// editor → fold a last `turn` into the tone → `quiesce` → save if dirty or editor was open → end the
/// tone as `end` says ([`ToneEnd`]) → `release(unit)` → `host.release()`. Skips `turn`, save and the
/// tone's end after a panic, and `turn` and save for [`ToneEnd::Undo`].
#[allow(clippy::too_many_arguments)]
fn ordered_release<P: OwnedPlugin>(
    host: UnitHost,
    mut plugin: P,
    unit: Option<Box<P::Unit>>,
    tone: &mut ToneKeeper,
    name: &str,
    allow_save: bool,
    end: ToneEnd,
    faults: &AtomicU32,
    reported: &mut u32,
) -> Result<(), String> {
    let slot = host.slot();
    let id = host.id();
    let t = Instant::now();
    let editor_open = plugin.editor() != Editor::Closed;
    if editor_open {
        plugin.editor_close();
    }
    let save = allow_save && end != ToneEnd::Undo;
    if save {
        let Reported { relist, changed } = plugin.turn(&(Arc::new(|_| {}) as EventSink));
        if relist || changed {
            tone.note_change(Instant::now());
        }
    }
    let keep = save && (editor_open || tone.dirty());
    plugin.quiesce();
    if keep {
        let _ = keep_tone(tone, slot, "unload", name, || plugin.state());
    }
    // When the host's shutdown or a recall's exchange is what ended the unit, its own file stays for the
    // unit under the same id (`unit_host::Row::keep_tone`, decided with the terminal `Back`);
    // any other end (the player's removal, a source replacement) retires it into the slot's file.
    match end {
        ToneEnd::Retire if allow_save && !host.keeps_tone() => tone.retire(),
        ToneEnd::Undo if allow_save => tone.undo_load(),
        ToneEnd::Retire | ToneEnd::Undo | ToneEnd::Stay => {}
    }
    plugin.release(unit);
    report_faults(faults, slot, reported);
    host.release();
    log::info!(
        "[plugin_host] engine slot {slot} unit {id} {} teardown: release={} ms",
        P::FORMAT,
        t.elapsed().as_millis()
    );
    Ok(())
}

/// The unit is still inside the engine when the loop ended (stop or panic): save if allowed and
/// dirty, abandon the row so any late box leaks, leak the plugin rather than unloading code the
/// audio thread may still execute, and release the reservation.
#[allow(clippy::too_many_arguments)]
fn abandon_in_engine<P: OwnedPlugin>(
    host: UnitHost,
    mut plugin: P,
    tone: &mut ToneKeeper,
    name: &str,
    allow_save: bool,
    faults: &AtomicU32,
    reported: &mut u32,
) -> Result<(), String> {
    // First, before any plugin call that could unwind: this thread's end must not set its latch while the
    // engine may still run the plugin (D5, D6).
    abandon_own_exit();
    let slot = host.slot();
    let id = host.id();
    let editor_open = plugin.editor() != Editor::Closed;
    if editor_open {
        plugin.editor_close();
    }
    if allow_save {
        let Reported { relist, changed } = plugin.turn(&(Arc::new(|_| {}) as EventSink));
        if relist || changed {
            tone.note_change(Instant::now());
        }
        if editor_open || tone.dirty() {
            let _ = keep_tone(tone, slot, "unload", name, || plugin.state());
        }
    }
    let msg = format!(
        "engine slot {slot} unit {id} {} teardown: unit is still in the engine; leaving the plugin loaded",
        P::FORMAT
    );
    log::error!("[plugin_host] {msg}");
    host.abandon();
    std::mem::forget(plugin);
    report_faults(faults, slot, reported);
    host.release();
    Err(msg)
}

/// This owner thread's latch never sets ([`ExitLatch::abandon`]): plugin code of its load may still run
/// (a unit the engine holds, a VST2 instance leaked unclosed). A thread with none (a fixture's) has nothing to abandon.
pub(super) fn abandon_own_exit() {
    OWN_EXIT.with(|e| {
        if let Some(exit) = e.borrow().as_ref() {
            exit.abandon();
        }
    });
}

/// End an owner before its plugin loaded (or before its code ran): undo what its load wrote, fail the
/// plate, release the reservation, answer `why` by its `class`.
fn fail_unloaded(
    host: UnitHost,
    tone: &mut ToneKeeper,
    ready: &mut Option<SyncSender<First>>,
    class: FailClass,
    why: String,
) {
    tone.undo_load();
    host.failed(why.clone());
    host.release();
    if let Some(tx) = ready.take() {
        let _ = tx.try_send(Err((class, why)));
    }
}

/// A load this host refuses before any of the plugin's code runs (D5 `Host`, [`Retry::Launch`]): its
/// binary gone since the scan, or an id no plugin of its format can have (VST3: not a 32-digit class id;
/// VST2: not 8 lowercase hex digits; CLAP: a NUL inside). One that passes may still fail later in the
/// plugin's own code (a binary removed in between, an id the file does not hold): that is `Plugin`.
fn refused_before_code(format: PluginFormat, path: &str, id: &str) -> Option<String> {
    let file = std::path::Path::new(path);
    match format {
        PluginFormat::Vst3 => {
            if super::super::scan::resolve_vst3_binary(file).is_none() {
                Some(format!("no loadable VST3 binary inside {path}"))
            } else if super::super::scan::hex_to_tuid(id).is_none() {
                Some(format!("bad VST3 class id: {id}"))
            } else {
                None
            }
        }
        PluginFormat::Clap => {
            if !file.is_file() {
                Some(format!("load failed: no CLAP file at {path}"))
            } else if id.contains('\0') {
                Some(format!("bad CLAP plugin id: {id:?}"))
            } else {
                None
            }
        }
        PluginFormat::Vst2 => {
            if !file.is_file() {
                Some(format!("no VST2 file at {path}"))
            } else if !(id.len() == 8 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) {
                Some(format!("bad VST2 plugin id: {id}"))
            } else {
                None
            }
        }
    }
}

/// An owner refused before any plugin code ran (no device, or [`refused_before_code`]): it ends as one
/// whose load failed does, answering `class` (`Host`).
fn refuse_unloaded(ctx: UnitCtx, class: FailClass, why: String) -> Result<(), String> {
    let UnitCtx { unit: host, ready, mut tone, .. } = ctx;
    fail_unloaded(host, &mut tone, &mut Some(ready), class, why);
    Ok(())
}

/// The refusal of an owner that finds no engine: before its load, and before its file is looked at (the
/// player's first refusal stays the device's).
const NO_DEVICE: &str = "no audio device is open";

/// The chain-unit owner loop every format shares: `load` builds the plugin and its unit from
/// `Setup`, this publishes params and plate metadata, claims, submits through [`UnitHost`], answers
/// the caller once (`Seated` or `Waiting`), serves requests and mailboxes, and tears down in order.
pub(super) fn serve_unit<P: OwnedPlugin>(
    ctx: UnitCtx,
    load: impl FnOnce(Setup<'_>) -> Result<Loaded<P>, String>,
) -> Result<(), String> {
    let UnitCtx {
        unit: host,
        running,
        claim,
        requests,
        params,
        params_tx,
        param_ids,
        sink,
        editor_parent,
        ready,
        mut tone,
        shared_name,
        load_gate,
    } = ctx;
    let slot = host.slot();
    let id = host.id();
    let faults = Arc::new(AtomicU32::new(0));
    let mut reported = 0u32;
    let mut ready = Some(ready);

    let Some(terms) = host.terms() else {
        fail_unloaded(host, &mut tone, &mut ready, FailClass::Host(Retry::Device), NO_DEVICE.to_string());
        return Ok(());
    };
    // The owner's last check before the plugin's code: its caller's gate (`load` is that code's start).
    if load_gate.is_some_and(|passes| !passes()) {
        fail_unloaded(host, &mut tone, &mut ready, FailClass::Host(Retry::Launch), LOAD_CANCELLED.to_string());
        return Ok(());
    }

    let setup = Setup {
        slot,
        terms,
        params,
        params_tx,
        sink: &sink,
        editor_parent,
        faults: faults.clone(),
        tone: &mut tone,
    };
    let Loaded { mut plugin, unit, name, tone: restored } = match load(setup) {
        Ok(loaded) => loaded,
        Err(e) => {
            fail_unloaded(host, &mut tone, &mut ready, FailClass::Plugin, e);
            return Ok(());
        }
    };

    // A named sound, a session or a recall putting the old chain back asked for this exact state. A
    // successful seat would otherwise report success even when the plugin only loaded its defaults.
    if tone.required() && restored.is_some_and(Restore::failed) {
        return fail_before_seat(
            host,
            plugin,
            Some(unit),
            &mut tone,
            format!("{name} refused the saved settings"),
            FailClass::Plugin,
            &mut ready,
            &faults,
            &mut reported,
        );
    }

    // Linux titles a unit's editor window with its plugin's name (Windows keeps its fixed title).
    #[cfg(target_os = "linux")]
    super::super::editor_window::set_editor_title(&name);
    publish_param_ids(&param_ids, &plugin.params().unwrap_or_default());
    let _ = shared_name.set(name.clone());
    let info = unit.info();
    host.activated(Activated { name: name.clone(), source: info.source, latency: info.latency });

    if !claim.claim() {
        return fail_before_seat(
            host,
            plugin,
            Some(unit),
            &mut tone,
            SETUP_TIMEOUT.to_string(),
            // Its caller answered `SETUP_TIMEOUT` already and reads nothing more.
            FailClass::Unresolved,
            &mut ready,
            &faults,
            &mut reported,
        );
    }

    // Every road a chain unit loads by comes here: the launch's restore, the player's add, a failed plate's retry.
    if restored.is_some_and(Restore::failed) {
        sink(PluginEvent::ToneFailed { name: name.clone() });
    }

    let mut seat = Seat::Owed { unit, activated_at: Some(terms) };
    let mut ever_seated = false;
    let mut pending_restart: Option<String> = None;
    // A request that comes while the plugin is between two layouts waits here for its restart, but not
    // across a take that holds the unit in, nor past `LAYOUT_WAIT`.
    let mut waiting: VecDeque<(Instant, OwnerRequest)> = VecDeque::new();
    // The plugin could not be saved as its editor closed or its changes went quiet: saved once it can be read.
    let mut save_owed = false;
    let between = |plugin: &P, seat: &Seat<P::Unit>, pending_restart: &Option<String>| {
        plugin.between_layouts() && !host.held() && (matches!(seat, Seat::Withdrawing { .. }) || pending_restart.is_some())
    };
    let save = |tone: &mut ToneKeeper, plugin: &mut P, why: &str| keep_tone(tone, slot, why, &name, || plugin.state());

    // A panic in the loop must not unwind past a unit the engine still runs (dropping the plugin
    // would deactivate and unload code the audio thread is inside): catch it here and check whether
    // the unit is back in hand or still in the engine.
    let served = catch_unwind(AssertUnwindSafe(|| {
        while running.load(Acquire) {
            while let Some(back) = host.take_back() {
                match back {
                    Back::Removed(unit) => {
                        return Exit::Returned { unit: own(unit), retire: true };
                    }
                    Back::Superseded(unit) => {
                        return Exit::Returned { unit: own(unit), retire: false };
                    }
                    Back::Dismissed => {
                        return Exit::Dismissed;
                    }
                    Back::Refused { unit, why } => {
                        let unit = own(unit);
                        let msg = refusal_reason(why);
                        if !ever_seated {
                            return Exit::FailedBeforeSeat { unit: Some(unit), why: msg, class: FailClass::Seat };
                        }
                        log::warn!("[plugin_host] engine slot {slot} unit {id}: reseat refused ({msg}); parking");
                        host.parked(msg);
                        seat = Seat::Parked { unit };
                    }
                    Back::Withdrawn { unit, .. } => {
                        ever_seated = true;
                        seat = Seat::Owed { unit: own(unit), activated_at: None };
                        pending_restart = None;
                    }
                    Back::Evicted { unit, .. } => {
                        if matches!(seat, Seat::Installing { op } if host.poll(op) == OpState::Applied) {
                            ever_seated = true;
                            send_answer(&mut ready, slot, id, Answer::Seated { name: name.clone(), tone: restored });
                        }
                        seat = Seat::Owed { unit: own(unit), activated_at: None };
                        pending_restart = None;
                    }
                }
            }

            note_restart(&host, &mut plugin, &mut seat, &mut pending_restart);

            if matches!(seat, Seat::Owed { .. }) {
                if let Some(exit) =
                    submit_owed(&host, &mut plugin, &name, &mut seat, ever_seated, ready.is_some())
                {
                    return exit;
                }
            }

            match seat {
                Seat::Installing { op } => match host.poll(op) {
                    OpState::Applied => {
                        seat = Seat::Seated;
                        ever_seated = true;
                        send_answer(&mut ready, slot, id, Answer::Seated { name: name.clone(), tone: restored });
                    }
                    OpState::Held => {
                        send_answer(&mut ready, slot, id, Answer::Waiting { name: name.clone(), tone: restored });
                    }
                    OpState::Pending if host.held() => {
                        send_answer(&mut ready, slot, id, Answer::Waiting { name: name.clone(), tone: restored });
                    }
                    OpState::Pending | OpState::Refused(_) | OpState::Rebuilt => {}
                },
                Seat::Withdrawing { op } => {
                    let _ = host.poll(op);
                }
                _ => {}
            }

            let Reported { relist, changed } = plugin.turn(&sink);
            if relist {
                publish_param_ids(&param_ids, &plugin.params().unwrap_or_default());
                sink(PluginEvent::ParamsChanged);
            }
            if relist || changed {
                tone.note_change(Instant::now());
            }

            // Every turn, editor or not (JUCE message thread + hosted editor close box).
            pump_thread_messages();
            let closed = plugin.idle();
            note_restart(&host, &mut plugin, &mut seat, &mut pending_restart);
            if closed {
                sink(PluginEvent::EditorClosed);
                save_owed = save(&mut tone, &mut plugin, "editor closed").is_err();
            }

            if between(&plugin, &seat, &pending_restart) {
                std::thread::sleep(Duration::from_millis(1));
            } else if save_owed && !plugin.between_layouts() {
                save_owed = false;
                let _ = save(&mut tone, &mut plugin, "owed");
            } else if waiting.is_empty() {
                let request = if plugin.editor() == Editor::Hosted {
                    wait_for_input(20);
                    requests.try_recv().ok()
                } else {
                    match requests.recv_timeout(OWNER_POLL) {
                        Ok(request) => Some(request),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                };
                waiting.extend(request.map(|r| (Instant::now(), r)));
            }
            waiting.extend(requests.try_iter().map(|r| (Instant::now(), r)));
            if !waiting.is_empty() {
                note_restart(&host, &mut plugin, &mut seat, &mut pending_restart);
            }
            let settling = between(&plugin, &seat, &pending_restart);
            if let Some(request) = next_request(&mut waiting, settling).and_then(|r| take_uncancelled(r, slot as u8)) {
                match request {
                    OwnerRequest::OpenEditor(_, reply) => {
                        let was_closed = plugin.editor() == Editor::Closed;
                        let res = if was_closed { plugin.editor_open() } else { Ok(()) };
                        let opened = was_closed && res.is_ok();
                        if reply.send(res).is_err() && opened {
                            plugin.editor_close();
                        }
                    }
                    OwnerRequest::CloseEditor(_, reply) => {
                        if plugin.editor() != Editor::Closed {
                            plugin.editor_close();
                            save_owed = save(&mut tone, &mut plugin, "editor closed").is_err();
                        }
                        let _ = reply.send(Ok(()));
                    }
                    OwnerRequest::SaveTone(reply) => {
                        let _ = reply.send(save(&mut tone, &mut plugin, "asked"));
                    }
                    OwnerRequest::SaveWaiting(reply) => {
                        let mut saved = Ok(());
                        if tone.dirty() {
                            saved = save(&mut tone, &mut plugin, "before a session import").map(drop);
                            // The plugin may take the last edit only at its next block: saved again, should
                            // the import fail.
                            tone.note_change(Instant::now());
                        }
                        let _ = reply.send(saved);
                    }
                    OwnerRequest::ListParams(reply) if settling => {
                        let _ = reply.send(Err("the plugin keeps changing its layout: its parameters cannot be read".to_string()));
                    }
                    OwnerRequest::ListParams(reply) => {
                        let res = plugin.params();
                        if let Ok(listed) = &res {
                            publish_param_ids(&param_ids, listed);
                        }
                        let _ = reply.send(res);
                    }
                    OwnerRequest::SetParamNormalized(id, value) => plugin.set_param_normalized(id, value),
                    OwnerRequest::Wake => {}
                }
            }

            if tone.poll(Instant::now()) {
                save_owed |= save(&mut tone, &mut plugin, "changes went quiet").is_err() && plugin.between_layouts();
            }
            report_faults(&faults, slot, &mut reported);
        }
        Exit::Stopped
    }));

    match served {
        Ok(Exit::FailedBeforeSeat { unit, why, class }) => {
            fail_before_seat(host, plugin, unit, &mut tone, why, class, &mut ready, &faults, &mut reported)
        }
        Ok(Exit::Returned { unit, retire }) => {
            let end = tone_end(&host, retire);
            let res = ordered_release(host, plugin, Some(unit), &mut tone, &name, true, end, &faults, &mut reported);
            if let Some(tx) = ready.take() {
                let _ = tx.try_send(Err((FailClass::Seat, "unit left before seating".to_string())));
            }
            res
        }
        Ok(Exit::Dismissed) => {
            let unit = seat.take_unit();
            let end = tone_end(&host, true);
            let res = ordered_release(host, plugin, unit, &mut tone, &name, true, end, &faults, &mut reported);
            if let Some(tx) = ready.take() {
                let _ = tx.try_send(Err((FailClass::Seat, "unit dismissed before seating".to_string())));
            }
            res
        }
        Ok(Exit::Stopped) | Err(_) => {
            let panicked = served.is_err();
            if panicked {
                log::error!(
                    "[plugin_host] engine slot {slot} unit {id}: the {} owner panicked; tearing the plugin down",
                    P::FORMAT
                );
            }
            let pending_op = match seat {
                Seat::Installing { op } | Seat::Withdrawing { op } => Some(op),
                _ => None,
            };
            let mut in_hand = seat.take_unit();
            let mut retire = false;
            let mut dismissed = false;
            let drain_shutdown = |in_hand: &mut Option<Box<P::Unit>>, retire: &mut bool, dismissed: &mut bool| {
                while let Some(back) = host.take_back_for_shutdown() {
                    match back {
                        Back::Removed(u) => {
                            *in_hand = Some(own(u));
                            *retire = true;
                        }
                        Back::Superseded(u) => {
                            *in_hand = Some(own(u));
                            *retire = false;
                        }
                        Back::Withdrawn { unit: u, .. }
                        | Back::Evicted { unit: u, .. }
                        | Back::Refused { unit: u, .. } => {
                            *in_hand = Some(own(u));
                        }
                        Back::Dismissed => {
                            *retire = true;
                            *dismissed = true;
                        }
                    }
                }
            };
            if let Some(op) = pending_op {
                let _ = host.poll(op);
            }
            drain_shutdown(&mut in_hand, &mut retire, &mut dismissed);
            if in_hand.is_none() && !dismissed && host.terms().is_some() && host.removal_in_flight() {
                let deadline = Instant::now() + STOP_RETURN_TIMEOUT;
                while in_hand.is_none() && !dismissed && Instant::now() < deadline {
                    if let Some(op) = pending_op {
                        let _ = host.poll(op);
                    }
                    drain_shutdown(&mut in_hand, &mut retire, &mut dismissed);
                    if in_hand.is_some() || dismissed || host.terms().is_none() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                drain_shutdown(&mut in_hand, &mut retire, &mut dismissed);
            }
            // A unit out of the engine (including a dismissed seat, whose box is already in hand or
            // ahead of `Dismissed` in the mailbox, or a box held in `Leave::Pending` during a
            // pending removal) takes the ordered release.
            if in_hand.is_some() || dismissed {
                let end = tone_end(&host, retire);
                ordered_release(host, plugin, in_hand, &mut tone, &name, !panicked, end, &faults, &mut reported)
            } else {
                abandon_in_engine(host, plugin, &mut tone, &name, !panicked, &faults, &mut reported)
            }
        }
    }
}

/// Load plugin `id` from `path` into a chain unit owned through `unit`: the owner and its install's
/// first answer, or the failure by D5's class with the owner's exit latch ([`LoadFail`]). The owner
/// refuses a load before the plugin's code runs when no device is open, then when its binary or its id
/// cannot be loaded ([`refused_before_code`]); its latch is the one [`hand_exit`] handed on this thread,
/// if any. Not gated: [`load_unit_gated`].
pub(crate) fn load_unit(
    format: PluginFormat,
    path: String,
    id: String,
    unit: UnitHost,
    editor_parent: usize,
    sink: EventSink,
    tone: Option<ToneBinding>,
) -> Result<(UnitOwner, Answer), LoadFail> {
    load_unit_gated(format, path, id, unit, editor_parent, sink, tone, None)
}

/// [`load_unit`] with `gate` passed on the owner thread after the owner's own checks, right before the
/// plugin's first code ([`LoadGate`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_unit_gated(
    format: PluginFormat,
    path: String,
    id: String,
    unit: UnitHost,
    editor_parent: usize,
    sink: EventSink,
    tone: Option<ToneBinding>,
    gate: Option<LoadGate>,
) -> Result<(UnitOwner, Answer), LoadFail> {
    let (checked_path, checked_id) = (path.clone(), id.clone());
    let spawn = move |run: Box<dyn FnOnce(UnitCtx) -> Result<(), String> + Send>| {
        // Checked on the owner thread, right before the load: the device first (as `serve_unit` checks it),
        // then the plugin's file as it stands then.
        let run = move |ctx: UnitCtx| {
            let refusal = if ctx.unit.terms().is_none() {
                Some((FailClass::Host(Retry::Device), NO_DEVICE.to_string()))
            } else {
                refused_before_code(format, &checked_path, &checked_id).map(|why| (FailClass::Host(Retry::Launch), why))
            };
            match refusal {
                Some((class, why)) => refuse_unloaded(ctx, class, why),
                None => run(ctx),
            }
        };
        spawn_owner(format, unit, editor_parent, sink, tone, gate, run, spawn_thread)
    };
    match format {
        PluginFormat::Clap => spawn(Box::new(move |ctx| {
            super::clap_engine::run(ctx, &id, move || {
                // SAFETY: PluginEntry::load runs the bundle's foreign entry-init code; the
                // out-of-process scan vetted the bundle.
                unsafe { PluginEntry::load(&path) }.map_err(|e| format!("load failed: {e}"))
            })
        })),
        PluginFormat::Vst3 => spawn(Box::new(move |ctx| super::vst3_host::engine::run(ctx, path, &id))),
        #[cfg(windows)]
        PluginFormat::Vst2 => spawn(Box::new(move |ctx| super::vst2_engine::run(ctx, path, &id))),
        // Linux hosts no VST2 (`host/mod.rs`): refused before any of the plugin's code, as an unloadable
        // binary is.
        #[cfg(not(windows))]
        PluginFormat::Vst2 => spawn(Box::new(move |ctx| {
            refuse_unloaded(ctx, FailClass::Host(Retry::Launch), "VST2 plugins are not hosted on Linux".to_string())
        })),
    }
}

/// Spawn a chain-unit owner thread (`lf-{format}-unit-{id}`) running `run` and wait for the initial
/// install's answer (`Seated`/`Waiting`, or `Unanswered` if the claim stood past a second wait); a
/// failure answers its reason alone (the fixtures'; [`load_unit`] answers its class too).
#[cfg(test)]
pub(super) fn spawn_unit(
    format: PluginFormat,
    unit: UnitHost,
    editor_parent: usize,
    sink: EventSink,
    tone: Option<ToneBinding>,
    run: impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static,
) -> Result<(UnitOwner, Answer), String> {
    spawn_unit_with(format, unit, editor_parent, sink, tone, run, spawn_thread)
}

/// The owner thread, named, from the OS.
fn spawn_thread(
    name: String,
    main: Box<dyn FnOnce() -> Result<(), String> + Send>,
) -> std::io::Result<JoinHandle<Result<(), String>>> {
    std::thread::Builder::new().name(name).spawn(main)
}

/// [`spawn_unit`] through `spawn` in place of the OS thread (a test's failing spawn).
#[cfg(test)]
pub(super) fn spawn_unit_with(
    format: PluginFormat,
    unit: UnitHost,
    editor_parent: usize,
    sink: EventSink,
    tone: Option<ToneBinding>,
    run: impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static,
    spawn: impl FnOnce(String, Box<dyn FnOnce() -> Result<(), String> + Send>) -> std::io::Result<JoinHandle<Result<(), String>>>,
) -> Result<(UnitOwner, Answer), String> {
    spawn_owner(format, unit, editor_parent, sink, tone, None, run, spawn).map_err(|fail| fail.why)
}

/// Spawn the owner and wait for its first answer, as [`spawn_unit`] says, answering a failure's class
/// and the owner's exit latch ([`LoadFail`]): the one [`hand_exit`] handed on this thread, else a new
/// one. Its guard is the first thing the owner thread holds, so it is set once the thread's last drop
/// ran, unless the owner abandoned a unit in the engine ([`abandon_in_engine`]). `load_gate` goes to the
/// owner ([`UnitCtx::load_gate`]).
#[allow(clippy::too_many_arguments)]
fn spawn_owner(
    format: PluginFormat,
    unit: UnitHost,
    editor_parent: usize,
    sink: EventSink,
    tone: Option<ToneBinding>,
    load_gate: Option<LoadGate>,
    run: impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static,
    spawn: impl FnOnce(String, Box<dyn FnOnce() -> Result<(), String> + Send>) -> std::io::Result<JoinHandle<Result<(), String>>>,
) -> Result<(UnitOwner, Answer), LoadFail> {
    let slot = unit.slot();
    let id = unit.id();
    let running = Arc::new(AtomicBool::new(true));
    let claim = Arc::new(LoadClaim::default());
    let edited = Arc::new(AtomicBool::new(false));
    let (params_tx, params) = RingBuffer::<ParamEvent>::new(EVENT_RING_CAP);
    let params_tx = Arc::new(Mutex::new(params_tx));
    let (request_tx, requests) = std::sync::mpsc::channel();
    let (ready, ready_rx) = ready_channel();
    let param_ids = ParamIds::default();
    let shared_name = Arc::new(OnceLock::new());
    let exit = HANDED_EXIT.with(|h| h.borrow_mut().take()).unwrap_or_default();
    let exit_guard = exit.guard();
    let own_exit = exit.clone();
    let caller = unit.clone();
    let ctx = UnitCtx {
        unit,
        running: running.clone(),
        claim: claim.clone(),
        requests,
        params,
        params_tx: params_tx.clone(),
        param_ids: param_ids.clone(),
        sink,
        editor_parent,
        ready,
        tone: ToneKeeper::new(tone, edited.clone()),
        shared_name: shared_name.clone(),
        load_gate,
    };
    let main = move || {
        let _exit = exit_guard;
        OWN_EXIT.with(|e| *e.borrow_mut() = Some(own_exit));
        run(ctx)
    };
    let owner = match spawn(format!("lf-{}-unit-{id}", format.as_str()), Box::new(main)) {
        Ok(owner) => owner,
        Err(e) => {
            let why = format!("spawn unit owner thread: {e}");
            caller.failed(why.clone());
            caller.release();
            // No owner ran (the closure's guard, dropped unrun, sets it too).
            exit.end();
            return Err(LoadFail { why, class: FailClass::Host(Retry::Launch), exit });
        }
    };

    let build_handle = |name: String, owner: JoinHandle<Result<(), String>>| UnitOwner {
        slot,
        id,
        format,
        name,
        running: running.clone(),
        owner: Mutex::new(Some(owner)),
        requests: request_tx,
        params_tx,
        param_ids,
        edited,
        exit: exit.clone(),
    };

    let wait = load_wait();
    let report = match ready_rx.recv_timeout(wait) {
        Err(RecvTimeoutError::Timeout) => {
            if claim.abandon() {
                // Setup hung before claiming: the plate says so now, the owner will release at its claim check,
                // and its latch is set when its thread ends.
                caller.timed_out(SETUP_TIMEOUT.to_string());
                running.store(false, Release);
                return Err(LoadFail { why: SETUP_TIMEOUT.to_string(), class: FailClass::Unresolved, exit });
            }
            log::warn!(
                "[plugin_host] engine slot {slot} unit {id}: setup outlasted {} ms after claim; waiting for engine answer",
                wait.as_millis()
            );
            match ready_rx.recv_timeout(wait) {
                Ok(ans) => Ok(ans),
                Err(RecvTimeoutError::Timeout) => {
                    drop(ready_rx);
                    let name = shared_name.get().cloned().unwrap_or_default();
                    return Ok((build_handle(name, owner), Answer::Unanswered));
                }
                Err(RecvTimeoutError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            }
        }
        other => other,
    };

    match report {
        Ok(Ok(answer)) => {
            let name = match &answer {
                Answer::Seated { name, .. } | Answer::Waiting { name, .. } => name.clone(),
                Answer::Unanswered => shared_name.get().cloned().unwrap_or_default(),
            };
            Ok((build_handle(name, owner), answer))
        }
        // Joined: the latch reads set at the answer.
        Ok(Err((class, why))) => {
            running.store(false, Release);
            let _ = owner.join();
            Err(LoadFail { why, class, exit })
        }
        // The owner ended without an answer (a panic: every runner answers before it ends otherwise). That
        // says nothing of the plugin: unresolved, with the latch as it reads once joined (unset if the
        // owner left its unit in the engine).
        Err(_) => {
            running.store(false, Release);
            let _ = owner.join();
            Err(LoadFail { why: "plugin unit owner exited before answering".to_string(), class: FailClass::Unresolved, exit })
        }
    }
}

/// Caller handle for a running chain-unit owner thread. Dropping it stops and joins the owner.
pub(crate) struct UnitOwner {
    slot: usize,
    id: UnitId,
    format: PluginFormat,
    name: String,
    running: Arc<AtomicBool>,
    owner: Mutex<Option<JoinHandle<Result<(), String>>>>,
    requests: Sender<OwnerRequest>,
    params_tx: Arc<Mutex<Producer<ParamEvent>>>,
    param_ids: ParamIds,
    /// The owner's `ToneKeeper` flag: a host parameter set is a change to save.
    edited: Arc<AtomicBool>,
    /// Set once the owner thread ended, unless it left its unit in the engine.
    exit: ExitLatch,
}

impl UnitOwner {
    #[cfg_attr(not(test), allow(dead_code))] // the tests read it
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The owner thread's exit latch (D5): set once the thread ended, whoever ended it, unless it left
    /// its unit in the engine ([`ExitLatch::abandon`]).
    pub(crate) fn exit_latch(&self) -> &ExitLatch {
        &self.exit
    }

    /// The plugin's parameters, with live values; refreshes the ids `set_param` accepts.
    pub(crate) fn list_params(&self) -> Result<Vec<ParamDesc>, String> {
        self.ask("list_params", ASK_TIMEOUT, OwnerRequest::ListParams)
    }

    /// Save the plugin's tone now, through its owner, into the store; returns the tone file's bytes.
    #[cfg(test)]
    pub(crate) fn take_tone(&self) -> Result<Vec<u8>, String> {
        self.save_tone().map(|saved| saved.bytes)
    }

    /// Save the plugin's tone now, through its owner, into the store; answers what the save did.
    pub(crate) fn save_tone(&self) -> Result<Saved, String> {
        self.ask("take_tone", ASK_TIMEOUT, OwnerRequest::SaveTone)
    }

    /// Save a change that waits to be saved, if one does, before a session import replaces the tone.
    pub(crate) fn save_waiting(&self) -> Result<(), String> {
        self.ask("save_waiting", SAVE_WAITING_TIMEOUT, OwnerRequest::SaveWaiting)
    }

    /// Set a parameter the plugin listed: the unit applies it at the start of the next block it
    /// renders, and a VST3 edit controller is told as well (`src-tauri/AGENTS.md` § Plugin hosting,
    /// "Host-set VST3 params go to BOTH halves"). Err for an id the plugin never listed (an unknown id
    /// can crash a plugin) or a full ring; the controller only hears what the processor got. The
    /// ring's lock is held through the controller's request too, so two sets from two threads reach
    /// both halves in the same order.
    pub(crate) fn set_param(&self, id: u32, value: f64) -> Result<(), String> {
        let unit = self.id;
        let known = self.param_ids.read().map(|set| set.contains(&id)).unwrap_or(false);
        if !known {
            return Err(format!("parameter {id} is not one the plugin of unit {unit} listed"));
        }
        let mut ring = self
            .params_tx
            .lock()
            .map_err(|_| format!("unit {unit} event queue is unavailable (lock poisoned)"))?;
        if ring.push(ParamEvent { id, value }).is_err() {
            return Err(format!("unit {unit} event queue is full; parameter {id} change was dropped"));
        }
        self.edited.store(true, Release);
        if self.format == PluginFormat::Vst3 && self.requests.send(OwnerRequest::SetParamNormalized(id, value)).is_err() {
            return Err(format!("unit {unit} owner thread gone; parameter {id} reached the processor, not the controller"));
        }
        Ok(())
    }

    /// Ask for a tone save without waiting (the app's exit waits on every reply under one deadline).
    #[cfg(test)]
    pub(crate) fn start_tone_save(&self) -> Result<Receiver<Result<Saved, String>>, String> {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.requests
            .send(OwnerRequest::SaveTone(reply_tx))
            .map_err(|_| "unit owner thread gone".to_string())?;
        Ok(reply_rx)
    }

    /// Open the plugin's editor (≤ 5 s; an editor that comes up later is closed again).
    pub(crate) fn open_editor(&self) -> Result<(), String> {
        owner_request_5s(&self.requests, "open_editor", OwnerRequest::OpenEditor)
    }

    pub(crate) fn close_editor(&self) -> Result<(), String> {
        owner_request_5s(&self.requests, "close_editor", OwnerRequest::CloseEditor)
    }

    /// Test-only: a stop's first step alone: the owner's loop ends at its next check, unwoken, and
    /// `stop` still joins it.
    #[cfg(test)]
    pub(super) fn stop_serving(&self) {
        self.running.store(false, Release);
    }

    /// Whether the owner thread has exited (e.g. after `Back::Removed` tore it down).
    pub(crate) fn is_finished(&self) -> bool {
        let owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        owner.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Signal the owner loop to exit and wake it without blocking.
    pub(crate) fn request_stop(&self) {
        self.running.store(false, Release);
        let _ = self.requests.send(OwnerRequest::Wake);
    }

    /// Wait for the owner thread to exit, if it has not already been joined.
    pub(crate) fn join(&self) -> Result<(), String> {
        let Some(owner) = self.owner.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return Ok(());
        };
        let t = Instant::now();
        let result = owner.join().unwrap_or_else(|_| Err("the unit owner thread panicked".to_string()));
        log::info!(
            "[plugin_host] engine slot {} unit {} owner joined in {} ms",
            self.slot,
            self.id,
            t.elapsed().as_millis()
        );
        result
    }

    /// Ask the owner loop to exit, wake it, and join the thread.
    #[cfg(test)]
    pub(crate) fn stop(self) -> Result<(), String> {
        self.request_stop();
        self.join()
    }

    /// One owner round trip for a request with a typed reply, bounded by `wait`.
    fn ask<T>(
        &self,
        op: &str,
        wait: Duration,
        build: impl FnOnce(SyncSender<Result<T, String>>) -> OwnerRequest,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.requests
            .send(build(reply_tx))
            .map_err(|_| "unit owner thread gone".to_string())?;
        reply_rx
            .recv_timeout(wait)
            .map_err(|e| format!("{op} timed out: {e}"))?
    }
}

impl Drop for UnitOwner {
    fn drop(&mut self) {
        self.request_stop();
        if let Err(e) = self.join() {
            log::error!("[plugin_host] engine slot {} unit {} stop: {e}", self.slot, self.id);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::any::Any;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use lf_engine::grid::Frame;
    use lf_engine::{SlotEvent, SlotEventKind, UnitCx, UnitInfo, UnitKind, UnitParam, UnitProcessor};

    use super::{serve_unit, spawn_owner, spawn_thread, Answer, EventSink, LoadFail, LoadGate, Loaded, OwnedPlugin, PluginFormat, Reported, Restore, Setup, Terms, ToneBinding, UnitCtx, UnitHost, UnitOwner};
    use crate::host::owned_plugin::Editor;
    use crate::host::ParamDesc;

    #[derive(Clone)]
    pub(crate) struct FakePluginConfig {
        pub(crate) name: String,
        pub(crate) source: bool,
        pub(crate) latency: Frame,
        pub(crate) state_bytes: Vec<u8>,
        pub(crate) on_state: Option<Arc<dyn Fn() + Send + Sync>>,
        pub(crate) on_reactivate: Option<Arc<dyn Fn() + Send + Sync>>,
        /// The role its unit reports from a re-activation on (an effect that comes back an instrument).
        pub(crate) source_after_reactivate: Option<bool>,
        pub(crate) on_release: Option<Arc<dyn Fn() + Send + Sync>>,
        /// Called at every owner turn (`OwnedPlugin::turn`): a test may hold the owner's loop there.
        pub(crate) on_turn: Option<Arc<dyn Fn() + Send + Sync>>,
        /// Called inside the load, after its tone read (`restores`), before the owner claims and submits.
        pub(crate) on_load: Option<Arc<dyn Fn() + Send + Sync>>,
        pub(crate) released_count: Option<Arc<AtomicUsize>>,
        pub(crate) exited_flag: Option<Arc<AtomicBool>>,
        /// When set, the load reads its tone as a real plugin's load does (`ToneKeeper::stored`) and
        /// records the state it would restore (`None`: nothing stored or unreadable).
        pub(crate) restores: Option<Arc<Mutex<Vec<Option<Vec<u8>>>>>>,
        /// When set, the load restores its tone as a real plugin's does: the state it reads
        /// (`ToneKeeper::stored`: a reload's imported tone, else the store's) replaces `state_bytes`, so a
        /// later save answers it. Nothing stored keeps `state_bytes`.
        pub(crate) adopt_tone: bool,
        /// While set, the plugin refuses the stored tone its load hands it, as `owned_plugin::restore_tone`
        /// reports one: the load goes on at its defaults.
        pub(crate) refuse_tone: Option<Arc<AtomicBool>>,
        /// When set, the load fails with this reason (after `on_load`), as a plugin's own setup does.
        pub(crate) fail_load: Option<String>,
        /// Set by a test: the plugin asks for a restart at the owner's next look (`take_restart`), once
        /// per set, as a plugin's own request does.
        pub(crate) restart: Option<Arc<AtomicBool>>,
        /// When set, the unit plays as a note source: while at least one key is held (from its slot's
        /// events) it writes this level on both channels, else silence (velocity ignored). `None`: it
        /// passes its input through.
        pub(crate) note_level: Option<f32>,
        /// What the unit makes of its input while it is no note source.
        pub(crate) gain: f32,
        /// When set, the plugin lists parameter 1 and takes the owner's edits at its next `process`, as a real
        /// one does: the last value taken lands here.
        pub(crate) edited: Option<Arc<Mutex<Option<f64>>>>,
    }

    impl Default for FakePluginConfig {
        fn default() -> Self {
            Self {
                name: "FakePlugin".to_string(),
                source: false,
                latency: 0,
                state_bytes: b"fake-tone".to_vec(),
                on_state: None,
                on_reactivate: None,
                source_after_reactivate: None,
                on_release: None,
                on_turn: None,
                on_load: None,
                released_count: None,
                exited_flag: None,
                restores: None,
                adopt_tone: false,
                refuse_tone: None,
                fail_load: None,
                restart: None,
                note_level: None,
                gain: 1.0,
                edited: None,
            }
        }
    }

    pub(crate) struct FakePluginUnit {
        source: bool,
        latency: Frame,
        note_level: Option<f32>,
        gain: f32,
        /// The keys held, one bit each (no allocation on the audio path).
        held: u128,
        /// The owner's edits and where they land ([`FakePluginConfig::edited`]).
        edits: Option<(rtrb::Consumer<super::ParamEvent>, Arc<Mutex<Option<f64>>>)>,
    }

    impl FakePluginUnit {
        fn hear(&mut self, kind: SlotEventKind) {
            match kind {
                SlotEventKind::NoteOn { key, .. } if key < 128 => self.held |= 1 << key,
                SlotEventKind::NoteOff { key } if key < 128 => self.held &= !(1 << key),
                SlotEventKind::AllNotesOff => self.held = 0,
                _ => {}
            }
        }
    }

    impl UnitProcessor for FakePluginUnit {
        fn info(&self) -> UnitInfo {
            UnitInfo { kind: UnitKind::Plugin, source: self.source, latency: self.latency }
        }

        fn process(&mut self, _cx: &UnitCx, input: [&[f32]; 2], events: &[SlotEvent], out: [&mut [f32]; 2]) {
            if let Some((edits, taken)) = &mut self.edits {
                while let Ok(edit) = edits.pop() {
                    *taken.lock().unwrap() = Some(edit.value);
                }
            }
            let Some(level) = self.note_level else {
                for (o, i) in out.into_iter().zip(input) {
                    o.iter_mut().zip(i).for_each(|(o, i)| *o = i * self.gain);
                }
                return;
            };
            let [l, r] = out;
            let mut next = 0;
            for (frame, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                while let Some(event) = events.get(next).filter(|e| e.offset as usize <= frame) {
                    self.hear(event.kind);
                    next += 1;
                }
                let v = if self.held != 0 { level } else { 0.0 };
                (*l, *r) = (v, v);
            }
            for event in &events[next..] {
                self.hear(event.kind);
            }
        }

        fn set_param(&mut self, _cx: &UnitCx, _param: UnitParam, _value: f64) -> Option<f64> {
            None
        }

        fn owes_edits(&self) -> bool {
            self.edits.as_ref().is_some_and(|(edits, _)| !edits.is_empty())
        }

        fn stop(&mut self) {}

        fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
            self
        }
    }

    struct FakeOwnedPlugin {
        cfg: FakePluginConfig,
    }

    impl OwnedPlugin for FakeOwnedPlugin {
        type Unit = FakePluginUnit;
        const FORMAT: &'static str = "CLAP";

        fn take_restart(&mut self) -> Option<String> {
            let asked = self.cfg.restart.as_ref().is_some_and(|r| r.swap(false, Ordering::SeqCst));
            asked.then(|| "the test asked for a restart".to_string())
        }

        fn reactivate(
            &mut self,
            mut unit: Box<Self::Unit>,
            _terms: Terms,
        ) -> Result<Box<Self::Unit>, (Box<Self::Unit>, String)> {
            if let Some(cb) = &self.cfg.on_reactivate {
                cb();
            }
            if let Some(source) = self.cfg.source_after_reactivate {
                unit.source = source;
            }
            Ok(unit)
        }

        fn turn(&mut self, _sink: &EventSink) -> Reported {
            if let Some(cb) = &self.cfg.on_turn {
                cb();
            }
            Reported::default()
        }

        fn idle(&mut self) -> bool {
            false
        }

        fn params(&mut self) -> Result<Vec<ParamDesc>, String> {
            let gain = ParamDesc { id: 1, name: "GAIN".into(), min_value: 0.0, max_value: 1.0, default_value: 0.0, value: 0.0 };
            Ok(self.cfg.edited.iter().map(|_| gain.clone()).collect())
        }

        fn state(&mut self) -> Result<Option<Vec<u8>>, String> {
            if let Some(cb) = &self.cfg.on_state {
                cb();
            }
            Ok(Some(self.cfg.state_bytes.clone()))
        }

        fn editor(&self) -> Editor {
            Editor::Closed
        }

        fn editor_open(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn editor_close(&mut self) {}

        fn release(self, unit: Option<Box<Self::Unit>>) {
            if let Some(cb) = &self.cfg.on_release {
                cb();
            }
            drop(unit);
            if let Some(cnt) = &self.cfg.released_count {
                cnt.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn spawn_fake_unit(
        unit_host: UnitHost,
        sink: EventSink,
        tone: Option<ToneBinding>,
        cfg: FakePluginConfig,
    ) -> Result<(UnitOwner, Answer), String> {
        spawn_fake_unit_typed(unit_host, sink, tone, cfg).map_err(|fail| fail.why)
    }

    /// [`spawn_fake_unit`] answering as `load_unit` does: a failure's class and the owner's exit latch.
    pub(crate) fn spawn_fake_unit_typed(
        unit_host: UnitHost,
        sink: EventSink,
        tone: Option<ToneBinding>,
        cfg: FakePluginConfig,
    ) -> Result<(UnitOwner, Answer), LoadFail> {
        spawn_fake_unit_gated(unit_host, sink, tone, cfg, None)
    }

    /// [`spawn_fake_unit_typed`] as `load_unit_gated` loads: `gate` passed right before the fake's load
    /// (its `restores`, `on_load`), which stands for the plugin's first code.
    pub(crate) fn spawn_fake_unit_gated(
        unit_host: UnitHost,
        sink: EventSink,
        tone: Option<ToneBinding>,
        cfg: FakePluginConfig,
        gate: Option<LoadGate>,
    ) -> Result<(UnitOwner, Answer), LoadFail> {
        let exited = cfg.exited_flag.clone();
        let run = move |ctx: UnitCtx| {
            let res = serve_unit(ctx, move |setup: Setup<'_>| {
                let mut cfg = cfg;
                // One read: a reload's imported tone is handed over once (`ToneKeeper::stored`).
                let stored = (cfg.restores.is_some() || cfg.adopt_tone).then(|| setup.tone.stored().ok().flatten()).flatten();
                if let Some(restores) = &cfg.restores {
                    restores.lock().unwrap_or_else(|e| e.into_inner()).push(stored.clone());
                }
                let refused = stored.is_some() && cfg.refuse_tone.as_ref().is_some_and(|r| r.load(Ordering::SeqCst));
                if refused {
                    setup.tone.keep_stored();
                }
                if let (true, Some(state)) = (cfg.adopt_tone, stored) {
                    cfg.state_bytes = state;
                }
                if let Some(cb) = &cfg.on_load {
                    cb();
                }
                if let Some(why) = &cfg.fail_load {
                    return Err(why.clone());
                }
                let unit = Box::new(FakePluginUnit { source: cfg.source, latency: cfg.latency, note_level: cfg.note_level, gain: cfg.gain, held: 0, edits: cfg.edited.clone().map(|taken| (setup.params, taken)) });
                let name = cfg.name.clone();
                Ok(Loaded { plugin: FakeOwnedPlugin { cfg }, unit, name, tone: refused.then_some(Restore::Refused) })
            });
            if let Some(flag) = exited {
                flag.store(true, Ordering::SeqCst);
            }
            res
        };
        spawn_owner(PluginFormat::Clap, unit_host, 0, sink, tone, gate, run, spawn_thread)
    }
}

/// Test-only: a format's fixture in a chain of a test device's engine, through the production owner: how
/// the CLAP, VST3 and VST2 fixtures load, serve and take out a plugin. No feed runs: a wait drains the
/// engine's events itself (`unit_host::drain_if_stale`).
#[cfg(all(test, windows))]
pub(super) mod in_chain {
    use super::*;
    use crate::engine_io::chain::PlateState;
    use crate::engine_io::test_rig::{TestDevice, PATIENCE};
    use crate::engine_io::unit_host::{Removal, Spec};
    use crate::host::tone::{ToneIdentity, ToneKey};

    /// Every event a loaded plugin's sink heard.
    pub(in super::super) type Seen = Arc<Mutex<Vec<PluginEvent>>>;

    /// A seated plugin, driven as its [`UnitOwner`].
    pub(in super::super) struct InChain {
        host: crate::engine_io::EngineHost,
        id: UnitId,
        owner: UnitOwner,
        tone: Option<Restore>,
    }

    impl std::ops::Deref for InChain {
        type Target = UnitOwner;
        fn deref(&self) -> &UnitOwner {
            &self.owner
        }
    }

    impl InChain {
        /// What the load did with the stored tone (`None`: nothing was stored).
        pub(in super::super) fn tone(&self) -> Option<Restore> {
            self.tone
        }

        /// Queue a request as the [`UnitOwner`]'s methods do, without waiting for its answer.
        pub(in super::super) fn queue(&self, request: OwnerRequest) {
            self.requests.send(request).expect("the owner is serving");
        }

        /// Whether the owner keeps the unit out: its restart failed, its plate reads failed and parked.
        pub(in super::super) fn parked(&self) -> bool {
            let chains = self.host.core.chain_snapshot().chains;
            chains.iter().flat_map(|c| &c.units).any(|u| u.id == self.id && u.state == PlateState::Failed && u.parked)
        }

        /// The player's removal, until the engine has handed the unit back: the owner ends at its next turn.
        pub(in super::super) fn take_out(&self, device: &TestDevice) {
            self.remove().expect("the engine lets the unit go");
            assert!(device.wait_blocks(8), "the unit's fade ends and its box is back");
        }

        fn remove(&self) -> Result<(), String> {
            match self.host.remove_unit(self.id) {
                Ok(Removal::Sent(op)) => self.host.wait_op(op, Duration::from_secs(10)).map(drop),
                Ok(Removal::Plate) | Err(_) => Ok(()),
            }
        }

        /// Take the unit out, if it still is in, and join its owner: its teardown's result.
        pub(in super::super) fn unload(self) -> Result<(), String> {
            if self.remove().is_ok() {
                let deadline = Instant::now() + PATIENCE;
                while !self.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            self.owner.stop()
        }
    }

    /// Load what `run` owns (a format's `run_with` over its fixture) at the head of chain `slot`,
    /// under an id of its own. A slot's `tone` binding becomes the unit's, which starts from the slot's file.
    pub(in super::super) fn load(
        format: PluginFormat,
        device: &TestDevice,
        slot: usize,
        tone: Option<ToneBinding>,
        run: impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static,
    ) -> (Result<InChain, String>, Seen) {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Relaxed);
        let plugin = tone.as_ref().map_or_else(
            || ToneIdentity { format: format.as_str().into(), path: "fixture".into(), id: "fixture".into() },
            |t| t.key.identity.clone(),
        );
        let tone = tone.map(|t| ToneBinding { key: ToneKey { unit: id, slot, identity: plugin.clone() }, ..t });
        let (host, seen) = (device.host().clone(), Seen::default());
        let unit = host.unit(slot, id, Spec::Plugin(plugin), 0, false).expect("the chain takes a unit");
        let heard = seen.clone();
        let sink: EventSink = Arc::new(move |e| heard.lock().unwrap().push(e));
        let loaded = spawn_unit(format, unit, 0, sink, tone, run).map(|(owner, answer)| match answer {
            Answer::Seated { tone, .. } => InChain { host, id, owner, tone },
            other => panic!("the unit seats at once: {other:?}"),
        });
        (loaded, seen)
    }

    /// `run` for a load whose caller gave up before the owner claimed it.
    pub(in super::super) fn given_up(
        run: impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static,
    ) -> impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static {
        move |ctx| {
            assert!(ctx.claim.abandon());
            run(ctx)
        }
    }

    /// The terms a test loads a plugin it owns itself at: 48 kHz, the engine's largest block.
    pub(in super::super) fn terms() -> Terms {
        Terms { generation: 0, rate: 48_000, max_block: 4096 }
    }
}

// The tests run on the Windows device fake (`engine_io::test_rig`).
#[cfg(all(test, windows))]
#[path = "unit_owner_tests.rs"]
mod request_tests;
#[cfg(all(test, windows))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::test_support::{spawn_fake_unit, FakePluginConfig};
    use super::{Answer, PluginEvent};
    use crate::engine_io::chain::PluginRef;
    use crate::engine_io::test_rig::TestDevice;
    use crate::engine_io::unit_host::Spec;
    use crate::host::tone::{Tone, ToneBinding, ToneKey, ToneStore};

    /// P4 fix r2 item 6: an evicted source superseded by a newer source after a rebuild retires its
    /// tone (D1: replaced source promotes its unit file to the slot file), while the newer source
    /// stays seated.
    #[test]
    fn p4f2_6_evicted_source_replaced_after_rebuild_retires_tone_and_keeps_newer_source() {
        let device = TestDevice::start(48_000, 256, Duration::from_millis(2), |_| 0.0);
        let host = device.host().clone();

        let dir = std::env::temp_dir().join(format!(
            "bleeploop-p4f2-item6-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = ToneStore::new(dir.clone());

        let synth_a = PluginRef {
            format: "clap".into(),
            path: "C:\\plugins\\SynthA.clap".into(),
            id: "synth.a".into(),
        };
        let synth_b = PluginRef {
            format: "clap".into(),
            path: "C:\\plugins\\SynthB.clap".into(),
            id: "synth.b".into(),
        };

        let (in_reactivate_tx, in_reactivate_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (resume_reactivate_tx, resume_reactivate_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let resume_reactivate_rx = Arc::new(std::sync::Mutex::new(Some(resume_reactivate_rx)));
        let a_exited = Arc::new(AtomicBool::new(false));
        let paused_once = Arc::new(AtomicBool::new(false));

        let uh_a = host.unit(0, 610, Spec::Plugin(synth_a.clone()), 0, false).unwrap();
        let binding_a = ToneBinding {
            store: store.clone(),
            key: ToneKey { unit: 610, slot: 0, identity: synth_a.clone() },
            imported: None,
            required: false,
        };
        let p_once = paused_once.clone();
        let (owner_a, ans_a) = spawn_fake_unit(
            uh_a,
            Arc::new(|_| {}),
            Some(binding_a),
            FakePluginConfig {
                name: "SynthA".into(),
                source: true,
                state_bytes: b"synth-a-dialed-in".to_vec(),
                on_reactivate: Some(Arc::new(move || {
                    if !p_once.swap(true, Ordering::AcqRel) {
                        let _ = in_reactivate_tx.try_send(());
                        if let Some(rx) = resume_reactivate_rx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            let _ = rx.recv_timeout(Duration::from_secs(10));
                        }
                    }
                })),
                exited_flag: Some(a_exited.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(ans_a, Answer::Seated { .. }), "got {ans_a:?}");

        // Save A's tone so its unit file exists on disk while the slot file does not.
        let saved_bytes = owner_a.take_tone().unwrap();
        assert!(!saved_bytes.is_empty());
        assert!(dir.join("unit-610.tone").exists(), "unit-610.tone should exist before rebuild");
        assert_eq!(store.load(0, &synth_a).unwrap(), None, "slot file should be empty before retire");

        // Rebuild: A is evicted and enters reactivate, pausing before its retry submit.
        device.rebuild_at(96_000, 512);
        in_reactivate_rx
            .recv_timeout(crate::engine_io::test_rig::PATIENCE)
            .expect("owner A did not enter reactivate after rebuild");

        // While A is paused in reactivate, seat newer source B in slot 0.
        let uh_b = host.unit(0, 611, Spec::Plugin(synth_b.clone()), 0, false).unwrap();
        let (owner_b, ans_b) = spawn_fake_unit(
            uh_b,
            Arc::new(|_| {}),
            None,
            FakePluginConfig {
                name: "SynthB".into(),
                source: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(ans_b, Answer::Seated { .. }), "got {ans_b:?}");

        // Resume A so it submits against the new engine while newer source B heads slot 0.
        let _ = resume_reactivate_tx.try_send(());

        // Wait for owner A to exit on its own (no stop requested).
        let deadline = Instant::now() + crate::engine_io::test_rig::PATIENCE;
        while !a_exited.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "owner A did not exit after being replaced");
            std::thread::sleep(Duration::from_millis(5));
        }

        // Newer source B stays seated in slot 0.
        let chain_ids: Vec<u32> = {
            let rt = host.core.rt.lock().unwrap();
            rt.engine.as_ref().unwrap().chain(0).map(|s| s.unit).collect()
        };
        assert_eq!(chain_ids, vec![611], "newer source B must stay seated in slot 0");

        // Old owner A's tone MUST be retired (unit file promoted to slot 0 file).
        assert!(
            !dir.join("unit-610.tone").exists(),
            "replaced evicted source A must retire its unit-610.tone file"
        );
        let promoted = store
            .load(0, &synth_a)
            .unwrap()
            .expect("replaced evicted source A's tone must be promoted to slot 0 file");
        assert_eq!(promoted.state, b"synth-a-dialed-in");

        let _ = host.remove_unit(611);
        host.shutdown();
        let _ = owner_a.stop();
        let _ = owner_b.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A plugin that refuses its stored tone seats at its defaults and says so once; one asked for that exact
    /// tone fails its load instead and says nothing more; one that takes it says nothing.
    #[test]
    fn a_refused_stored_tone_is_told_once_and_an_exact_one_fails_the_load() {
        let device = TestDevice::start(48_000, 256, Duration::from_millis(2), |_| 0.0);
        let host = device.host().clone();
        let dir = std::env::temp_dir().join(format!("bleeploop-tone-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = ToneStore::new(dir.clone());
        let amp = PluginRef { format: "clap".into(), path: "C:\\plugins\\Amp.clap".into(), id: "amp".into() };

        for (unit, refuses, required) in [(630, true, false), (631, true, true), (632, false, false)] {
            let key = ToneKey { unit, slot: 0, identity: amp.clone() };
            store.redeem(&key, Tone { identity: amp.clone(), name: "Amp".into(), state: b"dialed-in".to_vec() }).unwrap();
            let told = Arc::new(std::sync::Mutex::new(Vec::new()));
            let events = told.clone();
            let loaded = spawn_fake_unit(
                host.unit(0, unit, Spec::Plugin(amp.clone()), 0, false).unwrap(),
                Arc::new(move |event| events.lock().unwrap().push(event)),
                Some(ToneBinding { store: store.clone(), key, imported: None, required }),
                FakePluginConfig {
                    name: "Amp".into(),
                    adopt_tone: true,
                    refuse_tone: Some(Arc::new(AtomicBool::new(refuses))),
                    ..Default::default()
                },
            );
            assert_eq!(loaded.is_err(), required, "unit {unit}");
            let want = if refuses && !required { vec![PluginEvent::ToneFailed { name: "Amp".into() }] } else { Vec::new() };
            assert_eq!(*told.lock().unwrap(), want, "unit {unit}");
            if let Ok((owner, answer)) = loaded {
                assert!(matches!(answer, Answer::Seated { .. }), "got {answer:?}");
                let _ = host.remove_unit(unit);
                let _ = owner.stop();
            }
        }
        host.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D5, D6: a VST2 instance this host refuses after its constructor ran (`OpenError::Refused`) stays
    /// leaked, unclosed, with its module, and its code may still run (a thread its constructor started):
    /// the load answers `Plugin` with its owner's latch abandoned, unset once the owner was joined.
    #[test]
    fn d5_a_vst2_instance_refused_after_its_constructor_leaves_the_latch_unset() {
        use super::super::vst2_engine::{self, Opened};
        use crate::host::vst2::fixture::{self, Shape};

        let device = TestDevice::start(48_000, 256, Duration::from_millis(2), |_| 0.0);
        let host = device.host().clone();
        let plugin = PluginRef { format: "vst2".into(), path: "C:\\plugins\\Refused.dll".into(), id: "4c664678".into() };
        let unit_host = host.unit(0, 620, Spec::Plugin(plugin), 0, false).unwrap();
        let run = |ctx: super::UnitCtx| {
            // Refused by `validate` after the entry (the plugin's constructor) ran.
            fixture::arm(Shape { magic: 0x1234_5678, ..Shape::default() });
            vst2_engine::run_with(ctx, "4c664678", || {
                Ok(Opened { module: None, entry: fixture::entry, file_stem: "Refused".to_string() })
            })
        };
        match super::spawn_owner(super::PluginFormat::Vst2, unit_host, 0, Arc::new(|_| {}), None, None, run, super::spawn_thread) {
            Err(fail) => {
                assert_eq!(fail.class, super::FailClass::Plugin, "got: {}", fail.why);
                assert!(!fail.exit.is_set(), "the leaked instance's code may still run: {}", fail.why);
            }
            Ok(_) => panic!("expected the refused instance to fail the load"),
        }
        host.shutdown();
    }
}
