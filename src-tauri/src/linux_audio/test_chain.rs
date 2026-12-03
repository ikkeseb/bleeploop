//! JACK's opt-in, debug-only effect chain. The command thread builds at the device rate; the
//! callback takes the same slot messages as Windows. The feed is the only event-ring reader and
//! answers each edit from its Seat, while Chain and UnitParam supply the applied rack on the wire.
use lf_engine::{
    ChainSeat, Engine, Event, Left, SeatOp, SeatOutcome, SlotPort, UnitId, UnitKind, UnitProcessor, SLOT_COUNT,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{atomic::Ordering::Acquire, mpsc, Arc};
use std::time::Duration;
use tauri::Manager;

use super::chain::{ChainRev, ChainState, PlateState, PluginRef, UnitSpec, UnitState, WireParams};
use super::{builtins, lock, plugins, test_chain_enabled, App};
use crate::host::engine_slot::{self, EngineSlotHandle, PluginFormat};
use crate::host::PluginHostState;

// Releasing a handle joins foreign code. Transfer it out of the feed thread and ports lock.
struct External {
    plugin: PluginRef,
    name: String,
    token: u64,
    bypass: bool,
    parked_error: Option<String>,
    handle: Option<EngineSlotHandle>,
    cleanup: mpsc::Sender<Cleanup>,
}

impl Drop for External {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            if let Err(e) = self.cleanup.send(Cleanup::Unload(handle)) {
                log::error!("[plugin_host] chain cleanup worker lost; retaining its plugin");
                std::mem::forget(e.0);
            }
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Added {
    Seated,
    Waiting,
}

type Reply = Result<Added, String>;

struct Pending {
    unit: UnitId,
    op: SeatOp,
    reply: Option<mpsc::Sender<Reply>>,
}

#[derive(Default)]
pub(super) struct Rack {
    /// Initial values are what the built-in's setters accepted. Subsequent values come only from
    /// UnitParam. A pending install reserves its id across both slots without publishing a seat.
    params: BTreeMap<UnitId, WireParams>,
    external: BTreeMap<UnitId, External>,
    /// Requested place including temporarily absent instances.
    order: [Vec<UnitId>; SLOT_COUNT],
    /// Last seats confirmed by the engine callback, cleared on rebuild.
    seats: [Vec<ChainSeat>; SLOT_COUNT],
    pending: [Option<Pending>; SLOT_COUNT],
    chains: Arc<[ChainState; SLOT_COUNT]>,
    rev: u64,
}

impl Rack {
    /// The rack as the feed sends it; the caller stamps the generation it drained.
    pub(super) fn snapshot(&self) -> ChainRev {
        ChainRev {
            generation: 0,
            rev: self.rev,
            chains: self.chains.clone(),
        }
    }

    fn forget(&mut self, slot: usize, unit: UnitId) {
        self.external.remove(&unit);
        self.params.remove(&unit);
        self.order[slot].retain(|&id| id != unit);
        self.seats[slot].retain(|seat| seat.unit != unit);
    }

    fn insert_at(&mut self, slot: usize, at: usize, unit: UnitId) -> usize {
        let order = &mut self.order[slot];
        let pos = at.min(order.len());
        order.insert(pos, unit);
        pos
    }

    fn check_add(&self, slot: usize, unit: UnitId) -> Result<(), String> {
        if slot >= SLOT_COUNT {
            return Err("invalid chain slot".into());
        }
        if self.pending[slot].is_some() {
            return Err("a chain edit is still pending in this slot".into());
        }
        if unit == 0 || self.params.contains_key(&unit) || self.external.contains_key(&unit) {
            return Err("chain unit id is zero or already in use".into());
        }
        Ok(())
    }

    pub(super) fn placement(
        &self,
        slot: usize,
        unit: UnitId,
        token: u64,
        sent: impl Fn(UnitId) -> bool,
    ) -> Option<(usize, bool)> {
        let ext = self.external.get(&unit).filter(|ext| ext.token == token)?;
        let order = &self.order[slot];
        let at = order.iter().position(|&id| id == unit)?;
        let preceding = order[..at]
            .iter()
            .filter(|&&id| self.params.contains_key(&id) || sent(id))
            .count();
        Some((preceding, ext.bypass))
    }

    pub(super) fn note_parked(&mut self, slot: usize, unit: UnitId, token: u64, error: &str) {
        let Some(ext) = self.external.get_mut(&unit).filter(|ext| ext.token == token) else {
            return;
        };
        ext.parked_error = Some(error.to_string());
        if self.pending[slot]
            .as_ref()
            .is_some_and(|p| p.unit == unit && p.op == SeatOp::Install)
        {
            if let Some(mut pending) = self.pending[slot].take() {
                if let Some(reply) = pending.reply.take() {
                    let _ = reply.send(Err(error.to_string()));
                }
            }
        }
        self.publish(slot);
    }

    /// Update the order of the seats the engine actually holds. During reactivation, the owners
    /// can return in any order. An absent owner's place must survive those partial snapshots.
    fn follow(&mut self, slot: usize, seats: impl Iterator<Item = ChainSeat>) {
        let mut present = Vec::new();
        for seat in seats {
            if let Some(ext) = self.external.get_mut(&seat.unit) {
                ext.bypass = seat.bypassed;
                ext.parked_error = None;
            }
            if self.order[slot].contains(&seat.unit) {
                present.push(seat.unit);
            }
        }
        let mut applied = present.iter();
        for id in &mut self.order[slot] {
            if present.contains(id) {
                *id = *applied.next().expect("one entry per present unit");
            }
        }
    }

    fn publish(&mut self, slot: usize) {
        let mut next = ChainState {
            held: self.chains[slot].held,
            ..Default::default()
        };
        for &id in &self.order[slot] {
            if let Some(seat) = self.seats[slot].iter().find(|s| s.unit == id) {
                let latency = i64::from(seat.latency);
                let (name, plugin, params) = match seat.kind {
                    UnitKind::Plugin => {
                        let Some(ext) = self.external.get(&seat.unit) else {
                            continue;
                        };
                        (ext.name.as_str(), Some(ext.plugin.clone()), None)
                    }
                    UnitKind::Echo | UnitKind::Ring => {
                        let Some(params) = self.params.get(&seat.unit) else {
                            continue;
                        };
                        (
                            if seat.kind == UnitKind::Echo {
                                "ECHO"
                            } else {
                                "RING MOD"
                            },
                            None,
                            Some(params.clone()),
                        )
                    }
                    _ => continue,
                };
                next.latency += latency;
                next.units.push(UnitState {
                    id: seat.unit,
                    kind: seat.kind,
                    plugin,
                    params,
                    bypass: seat.bypassed,
                    source: false,
                    name: name.into(),
                    latency,
                    state: PlateState::Seated,
                    error: None,
                    parked: false,
                    held: false,
                    reloading: false,
                });
            } else if let Some(ext) = self.external.get(&id) {
                let (state, parked, error) = if let Some(err) = &ext.parked_error {
                    (PlateState::Failed, true, Some(err.clone()))
                } else if ext.handle.is_none() {
                    (PlateState::Loading, false, None)
                } else {
                    (PlateState::Waiting, false, None)
                };
                next.units.push(UnitState {
                    id,
                    kind: UnitKind::Plugin,
                    plugin: Some(ext.plugin.clone()),
                    params: None,
                    bypass: ext.bypass,
                    source: false,
                    name: ext.name.clone(),
                    latency: 0,
                    state,
                    error,
                    parked,
                    held: false,
                    reloading: false,
                });
            }
        }
        if next != self.chains[slot] {
            Arc::make_mut(&mut self.chains)[slot] = next;
            self.rev += 1;
        }
    }

    pub(super) fn before_rebuild(&mut self, engine: &Engine) {
        for slot in 0..SLOT_COUNT {
            self.follow(slot, engine.chain(slot));
        }
    }

    pub(super) fn rebuild(&mut self) {
        self.params.clear();
        for slot in 0..SLOT_COUNT {
            self.order[slot].retain(|id| self.external.contains_key(id));
            self.seats[slot].clear();
            // Never keep a pending edit across a rebuild: a failed reactivation would wedge the
            // slot permanently. An in-flight external install answers Waiting and surfaces via
            // the published Chain snapshot once its owner seats or parks.
            if let Some(mut pending) = self.pending[slot].take() {
                if pending.op == SeatOp::Install && self.external.contains_key(&pending.unit) {
                    if let Some(reply) = pending.reply.take() {
                        let _ = reply.send(Ok(Added::Waiting));
                    }
                }
            }
            if self.chains[slot].held {
                Arc::make_mut(&mut self.chains)[slot].held = false;
            }
            self.publish(slot);
        }
        self.rev += 1;
    }

    pub(super) fn returned(&mut self, slot: usize, unit: UnitId, token: u64, left: Left) {
        if !self.external.get(&unit).is_some_and(|ext| ext.token == token) {
            return;
        }
        match left {
            Left::Refused(why) => {
                if self.pending[slot]
                    .as_ref()
                    .is_some_and(|p| p.unit == unit && p.op == SeatOp::Install)
                {
                    if let Some(mut pending) = self.pending[slot].take() {
                        if let Some(reply) = pending.reply.take() {
                            let _ = reply.send(Err(format!("engine refused Install for unit {unit}: {why:?}")));
                        }
                    }
                }
                self.forget(slot, unit);
                self.publish(slot);
            }
            Left::Removed
                if self.pending[slot]
                    .as_ref()
                    .is_some_and(|p| p.unit == unit && p.op == SeatOp::Remove) =>
            {
                if let Some(mut pending) = self.pending[slot].take() {
                    if let Some(reply) = pending.reply.take() {
                        let _ = reply.send(Ok(Added::Seated));
                    }
                }
                self.forget(slot, unit);
                self.publish(slot);
            }
            _ => {}
        }
    }

    pub(super) fn observe(&mut self, event: Event) {
        match event {
            Event::Seat {
                slot,
                unit,
                op,
                outcome,
                ..
            } => {
                let slot = usize::from(slot);
                let Some(pending) = self.pending[slot].as_mut().filter(|p| p.unit == unit && p.op == op) else {
                    return;
                };
                let waiting = outcome == SeatOutcome::Waiting;
                if self.chains[slot].held != waiting {
                    Arc::make_mut(&mut self.chains)[slot].held = waiting;
                    self.rev += 1;
                }
                if let Some(reply) = pending.reply.take() {
                    let result = match outcome {
                        SeatOutcome::Applied => Ok(Added::Seated),
                        SeatOutcome::Waiting => Ok(Added::Waiting),
                        SeatOutcome::Refused(why) => Err(format!("engine refused {op:?} for unit {unit}: {why:?}")),
                    };
                    let _ = reply.send(result);
                }
                if !waiting {
                    self.pending[slot] = None;
                    if matches!(
                        (op, outcome),
                        (SeatOp::Install, SeatOutcome::Refused(_)) | (SeatOp::Remove, SeatOutcome::Applied)
                    ) {
                        self.forget(slot, unit);
                        self.publish(slot);
                    }
                }
            }
            Event::Chain { slot, len, seats, .. } => {
                let slot = usize::from(slot);
                let slice = &seats[..usize::from(len)];
                self.follow(slot, slice.iter().copied());
                self.seats[slot].clear();
                self.seats[slot].extend_from_slice(slice);
                self.publish(slot);
            }
            Event::UnitParam { unit, param, value, .. } => {
                let Some(params) = self.params.get_mut(&unit) else {
                    return;
                };
                let Some((_, old)) = params.0.iter_mut().find(|(key, _)| *key == param) else {
                    return;
                };
                if *old == value {
                    return;
                }
                *old = value;
                let has_row = self.chains.iter().any(|c| c.units.iter().any(|row| row.id == unit));
                if has_row {
                    for chain in Arc::make_mut(&mut self.chains) {
                        if let Some(row) = chain.units.iter_mut().find(|row| row.id == unit) {
                            row.params = Some(params.clone());
                            self.rev += 1;
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn submit(
        &mut self,
        ports: &mut [SlotPort; SLOT_COUNT],
        seated: &[Vec<(u64, UnitId)>; SLOT_COUNT],
        unit: UnitId,
        edit: Edit,
    ) -> Result<mpsc::Receiver<Reply>, String> {
        let slot = match &edit {
            Edit::Add { slot, .. } => *slot,
            Edit::Remove => self
                .order
                .iter()
                .position(|order| order.contains(&unit))
                .ok_or("unknown chain unit")?,
            Edit::Move(_) => self
                .chains
                .iter()
                .position(|chain| chain.units.iter().any(|row| row.id == unit))
                .ok_or("unknown chain unit")?,
        };
        let port = ports.get_mut(slot).ok_or("invalid chain slot")?;
        if let Edit::Remove = edit {
            let in_engine = seated[slot].iter().any(|&(_, id)| id == unit)
                || self.seats[slot].iter().any(|s| s.unit == unit);
            if self.external.contains_key(&unit) && !in_engine {
                if self.pending[slot].as_ref().is_some_and(|p| p.unit == unit) {
                    if let Some(mut pending) = self.pending[slot].take() {
                        if let Some(reply) = pending.reply.take() {
                            let _ = reply.send(Err("effect was removed before it seated".into()));
                        }
                    }
                }
                self.forget(slot, unit);
                self.publish(slot);
                let (tx, rx) = mpsc::channel();
                let _ = tx.send(Ok(Added::Seated));
                return Ok(rx);
            }
        }
        if self.pending[slot].is_some() {
            return Err("a chain edit is still pending in this slot".into());
        }
        let op = match edit {
            Edit::Add {
                processor,
                params,
                at,
                bypass,
                ..
            } => {
                self.check_add(slot, unit)?;
                let order_pos = at.min(self.order[slot].len());
                let engine_at = self.order[slot][..order_pos]
                    .iter()
                    .filter(|&&id| self.params.contains_key(&id) || seated[slot].iter().any(|&(_, sid)| sid == id))
                    .count();
                port.install_at(unit, 0, engine_at, bypass, None, processor)
                    .map_err(|_| "chain port is full")?;
                self.params.insert(unit, params);
                self.insert_at(slot, order_pos, unit);
                SeatOp::Install
            }
            Edit::Remove if port.remove(unit) => SeatOp::Remove,
            Edit::Move(to) => {
                let target_vis = to.min(self.chains[slot].units.len());
                let cur_vis = self.chains[slot].units.iter().position(|r| r.id == unit).unwrap_or(0);
                let prefix_end = if target_vis > cur_vis {
                    (target_vis + 1).min(self.chains[slot].units.len())
                } else {
                    target_vis
                };
                let engine_to = self.chains[slot].units[..prefix_end]
                    .iter()
                    .filter(|row| row.id != unit && row.state == PlateState::Seated)
                    .count();
                if !port.move_to(unit, engine_to) {
                    return Err("chain port is full".into());
                }
                SeatOp::Move
            }
            _ => return Err("chain port is full".into()),
        };
        Ok(self.expect(slot, unit, op))
    }

    fn expect(&mut self, slot: usize, unit: UnitId, op: SeatOp) -> mpsc::Receiver<Reply> {
        let (tx, rx) = mpsc::channel();
        self.pending[slot] = Some(Pending {
            unit,
            op,
            reply: Some(tx),
        });
        rx
    }
}

enum Edit {
    Add {
        slot: usize,
        at: usize,
        bypass: bool,
        params: WireParams,
        processor: Box<dyn UnitProcessor>,
    },
    Remove,
    Move(usize),
}

fn enabled(frontend_epoch: u32) -> Result<(), String> {
    if !test_chain_enabled() {
        return Err("the JACK chain test is disabled".into());
    }
    if frontend_epoch == 0 {
        return Err("the chain frontend has not initialized".into());
    }
    Ok(())
}

async fn edit(
    app: tauri::AppHandle,
    frontend_epoch: u32,
    unit: UnitId,
    prepare: impl FnOnce(u32) -> Result<Edit, String> + Send + 'static,
) -> Reply {
    enabled(frontend_epoch)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.try_state::<App>().ok_or("the audio engine did not start")?;
        let document = app.state::<PluginHostState>();
        plugins::current_document(&document, frontend_epoch)?;
        let core = &state.host.core;
        let (rate, generation) = {
            let ends = lock(&core.ends);
            (
                ends.as_ref().ok_or("no JACK engine")?.rate,
                core.engine_gen.load(Acquire),
            )
        };
        let edit = prepare(rate)?;
        let rx = {
            let mut slots = plugins::ports(core);
            plugins::current_document(&document, frontend_epoch)?;
            if core.engine_gen.load(Acquire) != generation || core.exiting.load(Acquire) {
                return Err("the JACK engine changed before the chain edit".into());
            }
            let slots = &mut *slots;
            let rack = slots.rack.as_mut().ok_or("no JACK test rack")?;
            let ports = slots.ports.as_mut().ok_or("no JACK engine")?;
            rack.submit(ports, &slots.seated, unit, edit)?
        };
        // The feed drains even without a page, and services the slot ports while the engine is idle.
        // A timeout leaves the reservation until the callback answers. A replacement drops the sender.
        answer(rx)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn answer(rx: mpsc::Receiver<Reply>) -> Reply {
    rx.recv_timeout(Duration::from_secs(3)).map_err(|e| match e {
        mpsc::RecvTimeoutError::Disconnected => "the JACK engine was replaced during the chain edit",
        mpsc::RecvTimeoutError::Timeout => "the JACK engine has not yet answered the chain edit",
    })?
}

/// Reserve before opening foreign code. Publish the handle only to the reservation that loaded it.
async fn add_external(
    app: tauri::AppHandle,
    epoch: u32,
    slot: usize,
    unit: UnitId,
    at: usize,
    bypass: bool,
    plugin: PluginRef,
) -> Reply {
    enabled(epoch)?;
    if slot >= SLOT_COUNT || unit == 0 {
        return Err("invalid chain slot or unit".into());
    }
    let format = PluginFormat::from_name(&plugin.format)
        .filter(|f| matches!(f, PluginFormat::Clap | PluginFormat::Vst3))
        .ok_or("the JACK chain supports CLAP and VST3 effects")?;
    let found = crate::host::plugin_scan_paths(app.clone(), vec![plugin.path.clone()]).await?;
    let descriptor = found
        .into_iter()
        .find(|p| p.path == plugin.path && p.format == plugin.format && p.id == plugin.id && p.is_effect == Some(true))
        .ok_or("the plugin is not a scanned audio effect")?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.try_state::<App>().ok_or("the audio engine did not start")?;
        let core = &state.host.core;
        let host = plugins::SlotHost::for_chain(core.clone(), slot, unit);
        let token = host.token();
        let owners = state.owners.as_ref().ok_or("the JACK chain test is disabled")?;
        let rx = {
            let mut ports = plugins::ports(core);
            plugins::current_document(&app.state::<PluginHostState>(), epoch)?;
            if core.exiting.load(Acquire) || ports.ports.is_none() {
                return Err("no JACK engine".into());
            }
            let rack = ports.rack.as_mut().ok_or("no JACK test rack")?;
            rack.check_add(slot, unit)?;
            rack.external.insert(
                unit,
                External {
                    plugin: plugin.clone(),
                    name: descriptor.name,
                    token,
                    bypass,
                    parked_error: None,
                    handle: None,
                    cleanup: owners.0.clone(),
                },
            );
            rack.insert_at(slot, at, unit);
            rack.publish(slot);
            rack.expect(slot, unit, SeatOp::Install)
        };
        let load = engine_slot::load(format, plugin.path, plugin.id, host, 0, Arc::new(|_| {}), None);
        {
            let mut ports = plugins::ports(core);
            let stale = plugins::current_document(&app.state::<PluginHostState>(), epoch).err();
            let Some(rack) = ports.rack.as_mut() else {
                drop(ports);
                if let Ok(handle) = load {
                    let _ = handle.unload();
                }
                return Err(stale.unwrap_or_else(|| "the JACK test rack closed during load".into()));
            };
            let has_reservation = rack.external.get(&unit).is_some_and(|ext| ext.token == token);
            if let Some(why) = stale {
                if has_reservation {
                    rack.forget(slot, unit);
                    if rack.pending[slot]
                        .as_ref()
                        .is_some_and(|p| p.unit == unit && p.op == SeatOp::Install)
                    {
                        rack.pending[slot] = None;
                    }
                    rack.publish(slot);
                }
                drop(ports);
                if let Ok(handle) = load {
                    let _ = handle.unload();
                }
                return Err(why);
            }
            let reservation = rack.external.get_mut(&unit).filter(|ext| ext.token == token);
            match (reservation, load) {
                (Some(ext), Ok(handle)) => {
                    ext.handle = Some(handle);
                    rack.publish(slot);
                }
                (Some(_), Err(why)) => {
                    rack.forget(slot, unit);
                    if rack.pending[slot]
                        .as_ref()
                        .is_some_and(|p| p.unit == unit && p.op == SeatOp::Install)
                    {
                        rack.pending[slot] = None;
                    }
                    rack.publish(slot);
                    return Err(why);
                }
                (None, Ok(handle)) => {
                    drop(ports);
                    handle.unload()?;
                    return Err("effect was removed while it loaded".into());
                }
                (None, Err(why)) => return Err(why),
            }
        }
        answer(rx)
    })
    .await
    .map_err(|e| e.to_string())?
}

enum Cleanup {
    Unload(EngineSlotHandle),
    Drained(mpsc::Sender<()>),
}

// One cleanup worker for the opt-in app. A slow plugin release cannot block the callback, its
// feed reader, or an unrelated chain edit. The existing host shutdown bounds the final drain.
#[derive(Clone)]
pub(super) struct Owners(mpsc::Sender<Cleanup>);

impl Owners {
    pub(super) fn new() -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("lf-chain-cleanup".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Cleanup::Unload(handle) => {
                            if let Err(why) = handle.unload() {
                                log::error!("[plugin_host] unloading chain effect: {why}");
                            }
                        }
                        Cleanup::Drained(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })?;
        Ok(Self(tx))
    }

    pub(super) fn shutdown(&self, core: &super::Core) {
        let mut handles = Vec::new();
        if let Some(rack) = plugins::ports(core).rack.as_mut() {
            for ext in rack.external.values_mut() {
                if let Some(handle) = ext.handle.take() {
                    handles.push(handle);
                }
            }
            rack.external.clear();
        }
        // Unload active chain handles concurrently so two slow plugins stay within the 8 s shutdown bound.
        let threads: Vec<_> = handles
            .into_iter()
            .enumerate()
            .filter_map(|(i, handle)| {
                std::thread::Builder::new()
                    .name(format!("lf-chain-unload-{i}"))
                    .spawn(move || {
                        if let Err(why) = handle.unload() {
                            log::error!("[plugin_host] unloading chain effect on shutdown: {why}");
                        }
                    })
                    .ok()
            })
            .collect();
        let (done, rx) = mpsc::channel();
        if self.0.send(Cleanup::Drained(done)).is_ok() {
            let _ = rx.recv();
        }
        for thread in threads {
            let _ = thread.join();
        }
    }
}

// Each command keeps its IPC name under a Rust name of its own: a `pub` command's hidden macros are
// exported at the crate root, where the shared `engine_io/chain_cmds.rs` (included, dormant) defines
// the same three names.
#[tauri::command(rename = "chain_add")]
pub(crate) async fn jack_chain_add(
    slot: usize,
    unit: UnitId,
    spec: UnitSpec,
    at: usize,
    tone_token: Option<u32>,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Reply {
    if spec.kind == UnitKind::Plugin {
        if tone_token.is_some() || spec.params.is_some() {
            return Err("plugin tones and parameters are unavailable in the JACK chain test".into());
        }
        return add_external(
            app,
            frontend_epoch,
            slot,
            unit,
            at,
            spec.bypass,
            spec.plugin.ok_or("missing plugin identity")?,
        )
        .await;
    }
    edit(app, frontend_epoch, unit, move |rate| {
        if !matches!(spec.kind, UnitKind::Echo | UnitKind::Ring) || spec.plugin.is_some() || tone_token.is_some() {
            return Err("the JACK chain supports ECHO, RING MOD and external effects".into());
        }
        let (processor, params) = builtins::build_builtin(spec.kind, &spec.params.unwrap_or_default().0, rate)?;
        Ok(Edit::Add {
            slot,
            at,
            bypass: spec.bypass,
            params: WireParams(params),
            processor,
        })
    })
    .await
}

#[tauri::command(rename = "chain_remove")]
pub(crate) async fn jack_chain_remove(unit: UnitId, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    edit(app, frontend_epoch, unit, |_| Ok(Edit::Remove)).await.map(drop)
}

#[tauri::command(rename = "chain_move")]
pub(crate) async fn jack_chain_move(
    unit: UnitId,
    to: usize,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<(), String> {
    edit(app, frontend_epoch, unit, move |_| Ok(Edit::Move(to)))
        .await
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lf_engine::{Engine, EngineConfig};

    fn fake_external(name: &str, token: u64, tx: &mpsc::Sender<Cleanup>) -> External {
        External {
            plugin: PluginRef {
                format: "clap".into(),
                path: format!("/tmp/{name}.clap"),
                id: name.into(),
            },
            name: name.into(),
            token,
            bypass: false,
            parked_error: None,
            handle: None,
            cleanup: tx.clone(),
        }
    }

    fn seat(unit: UnitId, bypassed: bool) -> ChainSeat {
        ChainSeat {
            unit,
            kind: UnitKind::Plugin,
            bypassed,
            latency: 0,
        }
    }

    #[test]
    fn reservations_follow_engine_answers_and_end_with_their_generation() {
        const RATE: u32 = 16_000;
        let mut config = EngineConfig::new(RATE);
        config.max_loop_seconds = 0.1;
        let (mut engine, mut handle) = Engine::new(config);
        let add = |slot| {
            let (processor, params) = builtins::build_builtin(UnitKind::Ring, &[], RATE).unwrap();
            Edit::Add {
                slot,
                at: 0,
                bypass: true,
                params: WireParams(params),
                processor,
            }
        };
        let empty_seated: [Vec<(u64, UnitId)>; SLOT_COUNT] = Default::default();
        let mut rack = Rack::default();
        let installed = rack.submit(&mut handle.slots, &empty_seated, 7, add(0)).unwrap();
        assert!(rack.submit(&mut handle.slots, &empty_seated, 7, add(1)).is_err());
        assert!(installed.try_recv().is_err());
        assert!(rack.snapshot().chains[0].units.is_empty());
        engine.service_slots_idle();
        while let Ok(event) = handle.events.pop() {
            rack.observe(event);
        }
        assert!(matches!(installed.try_recv(), Ok(Ok(Added::Seated))));
        let row = &rack.snapshot().chains[0].units[0];
        assert_eq!((row.id, row.kind, row.bypass), (7, UnitKind::Ring, true));

        let removed = rack.submit(&mut handle.slots, &empty_seated, 7, Edit::Remove).unwrap();
        assert!(rack.submit(&mut handle.slots, &empty_seated, 7, add(1)).is_err());
        engine.service_slots_idle();
        while let Ok(event) = handle.events.pop() {
            rack.observe(event);
        }
        assert!(matches!(removed.try_recv(), Ok(Ok(Added::Seated))));
        assert!(rack.snapshot().chains[0].units.is_empty());
        let next = rack.submit(&mut handle.slots, &empty_seated, 7, add(1)).unwrap();
        let mut slots = plugins::SlotPorts::default();
        slots.ports = Some(handle.slots);
        slots.rack = Some(rack);
        let (_new_engine, new_handle) = Engine::new(config);
        slots.replace(Some(Box::new(engine)), Some(new_handle.slots));
        assert!(matches!(next.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        assert_eq!(slots.rack.is_some(), test_chain_enabled());
        if let Some(fresh) = slots.rack.as_mut() {
            let ports = slots.ports.as_mut().unwrap();
            assert!(fresh.submit(ports, &slots.seated, 7, add(1)).is_ok());
        }
    }

    #[test]
    fn follow_and_placement_preserve_order_across_partial_snapshots() {
        let (tx, _rx) = mpsc::channel();
        let mut rack = Rack::default();
        for (unit, name, token) in [(10, "A", 1), (20, "B", 2), (30, "C", 3)] {
            rack.external.insert(unit, fake_external(name, token, &tx));
            rack.insert_at(0, 99, unit);
        }
        // Only C arrives first after a rebuild: A and B remain reserved ahead of it.
        rack.follow(0, [seat(30, false)].into_iter());
        assert_eq!(rack.order[0], vec![10, 20, 30]);
        assert_eq!(rack.placement(0, 10, 1, |id| id == 30), Some((0, false)));
        assert_eq!(rack.placement(0, 20, 2, |id| id == 30), Some((0, false)));
        // Once A arrives, B sits after A and ahead of C.
        rack.follow(0, [seat(10, true), seat(30, false)].into_iter());
        assert_eq!(rack.placement(0, 20, 2, |id| id == 10 || id == 30), Some((1, false)));
        assert_eq!(rack.placement(0, 10, 1, |_| false), Some((0, true)));
        // Reordering present units C ahead of A keeps absent B between them.
        rack.follow(0, [seat(30, false), seat(10, true)].into_iter());
        assert_eq!(rack.order[0], vec![30, 20, 10]);
        assert_eq!(rack.placement(0, 20, 2, |id| id == 30 || id == 10), Some((1, false)));
    }

    #[test]
    fn rebuild_clears_pending_without_wedging_and_answers_applied_remove() {
        let (tx, _rx) = mpsc::channel();
        let mut rack = Rack::default();
        rack.external.insert(11, fake_external("Amp", 1, &tx));
        rack.insert_at(0, 0, 11);
        let add_rx = rack.expect(0, 11, SeatOp::Install);
        rack.rebuild();
        assert!(matches!(add_rx.try_recv(), Ok(Ok(Added::Waiting))));
        assert!(rack.pending[0].is_none(), "rebuild must never leave a slot wedged");
        // Another unit can be checked for add immediately after rebuild.
        assert!(rack.check_add(0, 12).is_ok());

        // A remove applied on the outgoing engine before rebuild answers Ok via returned().
        let rem_rx = rack.expect(0, 11, SeatOp::Remove);
        rack.returned(0, 11, 1, Left::Removed);
        assert!(matches!(rem_rx.try_recv(), Ok(Ok(Added::Seated))));
        assert!(rack.pending[0].is_none());
        assert!(!rack.external.contains_key(&11));
        assert!(rack.order[0].is_empty());
    }

    #[test]
    fn parked_external_is_visible_and_removable_without_engine_seat() {
        const RATE: u32 = 16_000;
        let mut config = EngineConfig::new(RATE);
        config.max_loop_seconds = 0.1;
        let (_engine, mut handle) = Engine::new(config);
        let (tx, _rx) = mpsc::channel();
        let mut rack = Rack::default();
        rack.external.insert(21, fake_external("BrokenFx", 5, &tx));
        rack.insert_at(0, 0, 21);
        rack.publish(0);
        assert_eq!(rack.snapshot().chains[0].units[0].state, PlateState::Loading);

        // Simulate a failed reactivation after rebuild: plate becomes Failed + parked with its error,
        // and any pending install for it fails cleanly without wedging the slot.
        let pending = rack.expect(0, 21, SeatOp::Install);
        rack.note_parked(0, 21, 5, "activation failed at 44100 Hz");
        assert!(matches!(pending.try_recv(), Ok(Err(ref e)) if e.contains("44100")));
        assert!(rack.pending[0].is_none());
        let row = &rack.snapshot().chains[0].units[0];
        assert_eq!(row.state, PlateState::Failed);
        assert!(row.parked);
        assert_eq!(row.error.as_deref(), Some("activation failed at 44100 Hz"));

        // Removing an unseated external unit succeeds directly without needing an engine seat.
        let empty_seated: [Vec<(u64, UnitId)>; SLOT_COUNT] = Default::default();
        let removed = rack.submit(&mut handle.slots, &empty_seated, 21, Edit::Remove).unwrap();
        assert!(matches!(removed.try_recv(), Ok(Ok(Added::Seated))));
        assert!(rack.snapshot().chains[0].units.is_empty());
        assert!(rack.order[0].is_empty());
    }
}
