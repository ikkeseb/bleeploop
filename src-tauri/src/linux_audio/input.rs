//! Page input uses the same ownership and bounded command queue as native MIDI on Windows.
use std::sync::Mutex;

use lf_engine::{Command, TimedCommand};
use serde_json::{json, Value};
use tauri::ipc::Channel;

use crate::engine_io::midi::queue::{Out, Queue, Refused};
use crate::engine_io::midi::router::{Owner, Router};
use crate::engine_io::midi::ui_route::{ui_route, UiRoute};
use crate::engine_io::wire::{InputEvent, InputItem, WireCommand};
use crate::engine_io::mode::engine;
use crate::engine_io::{lock, EngineHost, RebuildHook};

/// The page's input under a lock of its own, which the page's sends, the feed's idle pass and an engine
/// swap share (`Jack` has its place in the lock order).
#[derive(Default)]
pub(crate) struct PageInput(pub(super) Mutex<Input>);

impl PageInput {
    /// A slot's seated SYNTH may have changed (`chain_cmds::forget_picks`: a chain add on `slot`,
    /// `unit`'s removal, a restore's add): the router forgets the picks it kept for them, so the next is
    /// sent, as native MIDI's router does on Windows. Every caller holds no lock when it calls.
    pub(crate) fn forget_picks(&self, slot: Option<u8>, unit: lf_engine::UnitId) {
        lock(&self.0).router.forget_picks(slot, unit);
    }
}

/// The page input's part in an engine swap, as native MIDI's (`engine_io/midi/mod.rs`). The swap holds
/// `run`, as every send does, so no send meets the pause.
impl RebuildHook for PageInput {
    fn pause(&self) {
        lock(&self.0).queue.pause();
    }

    fn rebuild(&self, _generation: u64) -> Vec<Command> {
        let mut input = lock(&self.0);
        let (fold, units) = input.queue.rebuild();
        input.router.engine_rebuilt();
        fold.commands().chain(units).collect()
    }

    fn resume(&self) {
        lock(&self.0).queue.resume();
    }
}

#[derive(Default)]
pub(super) struct Input {
    router: Router,
    queue: Queue,
    channel: Option<Channel<Value>>,
    origin: Option<f64>,
    epochs: u64,
    heard: Option<u64>,
}

impl Input {
    pub(super) fn subscribe(
        &mut self,
        host: &EngineHost,
        origin: f64,
        channel: Channel<Value>,
        running: bool,
    ) -> u64 {
        self.epochs += 1;
        if self.origin.is_none_or(|o| origin >= o) && origin.is_finite() {
            let mut releases = Vec::new();
            self.router.ui_epoch(self.epochs, &mut releases);
            self.admit(host, &releases, running);
            self.channel = Some(channel);
            self.origin = Some(origin);
            self.heard = None;
            self.publish_held();
        }
        self.epochs
    }

    fn publish_held(&mut self) {
        let held = self.router.held().read();
        if self.heard != Some(held.changes) {
            if let Some(channel) = &self.channel {
                let notes: Vec<_> = (0..128).filter(|&n| held.contains(n)).collect();
                let _ = channel.send(json!({"held":{"changes":held.changes,"notes":notes}}));
            }
            self.heard = Some(held.changes);
        }
    }

    pub(super) fn drain(&mut self, host: &EngineHost) {
        self.queue.drain(&mut |command| host.send(command).map_err(drop));
    }

    /// One batch into the queue, whole; a refused attack (or synth pick) is undone in the router,
    /// as the Windows MIDI host's `admit` does.
    fn admit(&mut self, host: &EngineHost, out: &[Out], running: bool) -> Option<&'static str> {
        self.drain(host);
        if let Err(reason) = self.queue.admit(out, running) {
            self.router.attack_refused(out);
            self.router.pick_refused(out);
            return Some(match reason {
                Refused::NoDevice => "noDevice",
                Refused::Full => "full",
                Refused::Paused => "rebuilding",
            });
        }
        self.drain(host);
        None
    }

    pub(super) fn send(
        &mut self,
        host: &EngineHost,
        epoch: u64,
        items: Vec<InputItem>,
        running: bool,
    ) -> Result<Option<&'static str>, String> {
        if self.router.epoch() != epoch || epoch == 0 {
            return Ok(Some("stale"));
        }
        // The outbox may retry a rejected call, so refuse the whole batch before touching the router.
        for item in &items {
            match item {
                InputItem::Engine(WireCommand(c)) if ui_route(c) == UiRoute::Router => {
                    return Err(format!("{c:?} goes through the note router"))
                }
                InputItem::Engine(WireCommand(c))
                    if c.unit().is_some() || c.kind_toggle().is_some() =>
                {
                    // The chain: what the page sends a seated unit on Windows passes (a built-in's
                    // params, a SYNTH's levels, bypass, the lamp, and each kind's IN FX row: one arm per kind).
                    if matches!(
                        c,
                        Command::SetUnitBypass(..)
                            | Command::SetUnitParam(_, lf_engine::UnitParam::Send(_), _)
                            | Command::SetUnitParam(_, lf_engine::UnitParam::Gain(_), _)
                            | Command::Action(lf_engine::Action::ToggleUnit(_))
                            | Command::ActionOn(_, lf_engine::Action::ToggleUnit(_))
                    ) || c.kind_toggle().is_some_and(|k| {
                        matches!(
                            k,
                            lf_engine::UnitKind::Echo
                                | lf_engine::UnitKind::Reverb
                                | lf_engine::UnitKind::Ring
                                | lf_engine::UnitKind::Ott
                        )
                    }) {
                        continue;
                    }
                    return Err("plug-in chains are unavailable on JACK".into())
                }
                _ => {}
            }
        }
        let mut dropped = None;
        let mut out = Vec::new();
        for item in items {
            let result = match item {
                InputItem::Engine(WireCommand(command)) => match ui_route(&command) {
                    UiRoute::Router => unreachable!(),
                    UiRoute::Queue if command == Command::SetTuner(false) && !running => None,
                    UiRoute::Queue => {
                        out.push(Out::new(command));
                        continue;
                    }
                    route => {
                        let queued = self.admit(host, &out, running);
                        out.clear();
                        dropped = dropped.or(queued);
                        if route == UiRoute::Live && !running {
                            Some("noDevice")
                        } else {
                            host.send(TimedCommand {
                                frame: None,
                                command,
                            })
                            .err()
                            .map(|_| "full")
                        }
                    }
                },
                InputItem::Input(event) => {
                    let queued = self.admit(host, &out, running);
                    dropped = dropped.or(queued);
                    out.clear();
                    match event {
                        InputEvent::Blur => self.router.ui_blur(epoch, &mut out),
                        InputEvent::SelectTarget { slot, target } => {
                            self.router.select_target(slot, target, &mut out)
                        }
                        InputEvent::Note {
                            owner,
                            note,
                            velocity,
                            on,
                        } => {
                            let owner = Owner::Ui { epoch, id: owner };
                            if on {
                                self.router.note_on(&owner, note, velocity, &mut out);
                            } else {
                                self.router.note_off(&owner, note, &mut out);
                            }
                        }
                        InputEvent::AllNotesOff => {
                            self.router.release_all(&mut out);
                            out.push(Out::new(Command::AllNotesOff));
                        }
                        InputEvent::PickSynth { slot, unit, instrument } => {
                            self.router.pick(slot, unit, instrument, &mut out)
                        }
                        // no MIDI port here, so no pedal asks it
                        InputEvent::NotesSlot(_) => {}
                    }
                    self.admit(host, &out, running)
                }
            };
            dropped = dropped.or(result);
            out.clear();
        }
        let queued = self.admit(host, &out, running);
        self.publish_held();
        Ok(dropped.or(queued))
    }
}

#[tauri::command]
pub(crate) async fn midi_subscribe(origin: f64, channel: Channel<Value>) -> Result<u64, String> {
    let host = engine()?.host()?;
    let run = lock(&host.core.jack.run);
    let mut input = lock(&host.core.jack.input.0);
    Ok(input.subscribe(&host, origin, channel, run.device.is_some()))
}

#[tauri::command]
pub(crate) async fn input_send(epoch: u64, items: Vec<InputItem>) -> Result<Option<&'static str>, String> {
    let host = engine()?.host()?;
    let run = lock(&host.core.jack.run);
    let running = run.device.as_ref().is_some_and(|d| d.fault().is_none());
    let mut input = lock(&host.core.jack.input.0);
    input.send(&host, epoch, items, running)
}
