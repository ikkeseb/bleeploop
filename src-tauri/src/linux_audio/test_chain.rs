//! JACK's opt-in, debug-only built-in chain. The command thread builds at the device rate; the
//! callback takes the same slot messages as Windows. The feed is the only event-ring reader and
//! answers each edit from its Seat, while Chain and UnitParam supply the applied rack on the wire.
use lf_engine::{Event, SeatOp, SeatOutcome, SlotPort, UnitId, UnitKind, UnitProcessor, SLOT_COUNT};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{atomic::Ordering::Acquire, mpsc, Arc};
use std::time::Duration;
use tauri::Manager;

use super::chain::ChainRev;
use super::chain_wire::{ChainState, PlateState, UnitSpec, UnitState, WireParams};
use super::{builtins, lock, plugins, test_chain_enabled, App};
use crate::host::PluginHostState;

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
    pending: [Option<Pending>; SLOT_COUNT],
    chains: Arc<[ChainState; SLOT_COUNT]>,
    rev: u64,
}

impl Rack {
    pub(super) fn snapshot(&self) -> ChainRev {
        ChainRev { rev: self.rev, chains: self.chains.clone() }
    }

    pub(super) fn observe(&mut self, event: Event) {
        match event {
            Event::Seat { slot, unit, op, outcome, .. } => {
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
                        self.params.remove(&unit);
                    }
                }
            }
            Event::Chain { slot, len, seats, .. } => {
                let slot = usize::from(slot);
                let mut next = ChainState { held: self.chains[slot].held, ..Default::default() };
                for seat in &seats[..usize::from(len)] {
                    let Some(params) = self.params.get(&seat.unit) else { continue };
                    let latency = i64::from(seat.latency);
                    let name = match seat.kind {
                        UnitKind::Echo => "ECHO",
                        UnitKind::Ring => "RING MOD",
                        _ => continue,
                    };
                    next.latency += latency;
                    next.units.push(UnitState {
                        id: seat.unit,
                        kind: seat.kind,
                        plugin: None,
                        params: Some(params.clone()),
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
                }
                if next != self.chains[slot] {
                    Arc::make_mut(&mut self.chains)[slot] = next;
                    self.rev += 1;
                }
            }
            Event::UnitParam { unit, param, value, .. } => {
                let Some(params) = self.params.get_mut(&unit) else { return };
                let Some((_, old)) = params.0.iter_mut().find(|(key, _)| *key == param) else { return };
                if *old == value {
                    return;
                }
                *old = value;
                for chain in Arc::make_mut(&mut self.chains) {
                    if let Some(row) = chain.units.iter_mut().find(|row| row.id == unit) {
                        row.params = Some(params.clone());
                        self.rev += 1;
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    fn submit(
        &mut self,
        ports: &mut [SlotPort; SLOT_COUNT],
        unit: UnitId,
        edit: Edit,
    ) -> Result<mpsc::Receiver<Reply>, String> {
        let slot = match &edit {
            Edit::Add { slot, .. } => *slot,
            _ => self
                .chains
                .iter()
                .position(|chain| chain.units.iter().any(|row| row.id == unit))
                .ok_or("unknown chain unit")?,
        };
        let port = ports.get_mut(slot).ok_or("invalid chain slot")?;
        if self.pending[slot].is_some() {
            return Err("a chain edit is still pending in this slot".into());
        }
        let op = match edit {
            Edit::Add { processor, params, at, bypass, .. } => {
                if unit == 0 || self.params.contains_key(&unit) {
                    return Err("chain unit id is zero or already in use".into());
                }
                port.install_at(unit, 0, at, bypass, None, processor).map_err(|_| "chain port is full")?;
                self.params.insert(unit, params);
                SeatOp::Install
            }
            Edit::Remove if port.remove(unit) => SeatOp::Remove,
            Edit::Move(to) if port.move_to(unit, to) => SeatOp::Move,
            _ => return Err("chain port is full".into()),
        };
        let (tx, rx) = mpsc::channel();
        self.pending[slot] = Some(Pending { unit, op, reply: Some(tx) });
        Ok(rx)
    }
}

enum Edit {
    Add { slot: usize, at: usize, bypass: bool, params: WireParams, processor: Box<dyn UnitProcessor> },
    Remove,
    Move(usize),
}

async fn edit(
    app: tauri::AppHandle,
    frontend_epoch: u32,
    unit: UnitId,
    prepare: impl FnOnce(u32) -> Result<Edit, String> + Send + 'static,
) -> Reply {
    if !test_chain_enabled() {
        return Err("the JACK built-in chain test is disabled".into());
    }
    if frontend_epoch == 0 {
        return Err("the chain frontend has not initialized".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.try_state::<App>().ok_or("the audio engine did not start")?;
        let document = app.state::<PluginHostState>();
        plugins::current_document(&document, frontend_epoch)?;
        let core = &state.host.core;
        let (rate, generation) = {
            let ends = lock(&core.ends);
            (ends.as_ref().ok_or("no JACK engine")?.rate, core.engine_gen.load(Acquire))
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
            rack.submit(slots.ports.as_mut().ok_or("no JACK engine")?, unit, edit)?
        };
        // The feed drains even without a page, and services the slot ports while the engine is idle.
        // A timeout leaves the reservation until the callback answers. A replacement drops the sender.
        rx.recv_timeout(Duration::from_secs(3)).map_err(|e| match e {
            mpsc::RecvTimeoutError::Disconnected => "the JACK engine was replaced during the chain edit",
            mpsc::RecvTimeoutError::Timeout => "the JACK engine has not yet answered the chain edit",
        })?
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn chain_add(
    slot: usize,
    unit: UnitId,
    spec: UnitSpec,
    at: usize,
    tone_token: Option<u32>,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Reply {
    edit(app, frontend_epoch, unit, move |rate| {
        if !matches!(spec.kind, UnitKind::Echo | UnitKind::Ring) || spec.plugin.is_some() || tone_token.is_some() {
            return Err("the JACK built-in chain test accepts ECHO and RING MOD only".into());
        }
        let (processor, params) = builtins::build_builtin(spec.kind, &spec.params.unwrap_or_default().0, rate)?;
        Ok(Edit::Add { slot, at, bypass: spec.bypass, params: WireParams(params), processor })
    })
    .await
}

#[tauri::command]
pub(crate) async fn chain_remove(unit: UnitId, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    edit(app, frontend_epoch, unit, |_| Ok(Edit::Remove)).await.map(drop)
}

#[tauri::command]
pub(crate) async fn chain_move(
    unit: UnitId,
    to: usize,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<(), String> {
    edit(app, frontend_epoch, unit, move |_| Ok(Edit::Move(to))).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lf_engine::{Engine, EngineConfig};

    #[test]
    fn reservations_follow_engine_answers_and_end_with_their_generation() {
        const RATE: u32 = 16_000;
        let mut config = EngineConfig::new(RATE);
        config.max_loop_seconds = 0.1;
        let (mut engine, mut handle) = Engine::new(config);
        let add = |slot| {
            let (processor, params) = builtins::build_builtin(UnitKind::Ring, &[], RATE).unwrap();
            Edit::Add { slot, at: 0, bypass: true, params: WireParams(params), processor }
        };
        let mut rack = Rack::default();
        let installed = rack.submit(&mut handle.slots, 7, add(0)).unwrap();
        assert!(rack.submit(&mut handle.slots, 7, add(1)).is_err());
        assert!(installed.try_recv().is_err());
        assert!(rack.snapshot().chains[0].units.is_empty());
        engine.service_slots_idle();
        while let Ok(event) = handle.events.pop() {
            rack.observe(event);
        }
        assert!(matches!(installed.try_recv(), Ok(Ok(Added::Seated))));
        let row = &rack.snapshot().chains[0].units[0];
        assert_eq!((row.id, row.kind, row.bypass), (7, UnitKind::Ring, true));

        let removed = rack.submit(&mut handle.slots, 7, Edit::Remove).unwrap();
        assert!(rack.submit(&mut handle.slots, 7, add(1)).is_err());
        engine.service_slots_idle();
        while let Ok(event) = handle.events.pop() {
            rack.observe(event);
        }
        assert!(matches!(removed.try_recv(), Ok(Ok(Added::Seated))));
        assert!(rack.snapshot().chains[0].units.is_empty());
        let next = rack.submit(&mut handle.slots, 7, add(1)).unwrap();
        let mut slots = plugins::SlotPorts::default();
        slots.ports = Some(handle.slots);
        slots.rack = Some(rack);
        let (_new_engine, new_handle) = Engine::new(config);
        slots.replace(Some(Box::new(engine)), Some(new_handle.slots));
        assert!(matches!(next.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        assert_eq!(slots.rack.is_some(), test_chain_enabled());
        if let Some(fresh) = slots.rack.as_mut() {
            assert!(fresh.submit(slots.ports.as_mut().unwrap(), 7, add(1)).is_ok());
        }
    }
}
