//! Page input uses the same ownership and bounded command queue as native MIDI on Windows.
use lf_engine::{Command, TimedCommand};
use serde_json::{json, Value};
use tauri::ipc::Channel;

use super::wire::{InputEvent, InputItem, WireCommand};
use super::EngineHost;
use super::{
    queue::{Fold, Out, Queue, Refused},
    router::{Owner, Router},
    ui_route::{ui_route, UiRoute},
};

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

    /// The engine was replaced: what the old one sounded or held is forgotten, and the queue empties into
    /// the folded target and wheels (for [`Input::resend`]) and its unit commands and kind toggles in queue
    /// order (for the chain host's gate, `Gate::on_rebuild`, as the Windows MIDI host's rebuild hands
    /// them over). Called under `run`, in the section that installs the new engine.
    pub(super) fn take_rebuilt(&mut self) -> (Fold, Vec<Command>) {
        self.router.engine_rebuilt();
        self.queue.rebuild()
    }

    /// Send the fold [`Input::take_rebuilt`] returned to the new engine, once the install has released
    /// the ports (a send takes `settings`, then `ends`, then `state`).
    pub(super) fn resend(&self, host: &EngineHost, fold: Fold) {
        for command in fold.commands() {
            let _ = host.send(TimedCommand {
                frame: None,
                command,
            });
        }
    }

    pub(super) fn drain(&mut self, host: &EngineHost) {
        self.queue.drain(&mut |command| host.send(command));
    }

    /// A DEV chain add or removal may have changed a slot's seated SYNTH: the router forgets the picks
    /// it kept for `slot` and `unit`, so the next is sent (`chain_cmds::forget_picks`, through
    /// `mode::MidiHost`, as native MIDI's router forgets them on Windows).
    #[cfg(debug_assertions)]
    pub(super) fn forget_picks(&mut self, slot: Option<u8>, unit: lf_engine::UnitId) {
        self.router.forget_picks(slot, unit);
    }

    /// One batch into the queue, whole; a refused attack (DEV: or synth pick) is undone in the router,
    /// as the Windows MIDI host's `admit` does.
    fn admit(&mut self, host: &EngineHost, out: &[Out], running: bool) -> Option<&'static str> {
        self.drain(host);
        if let Err(reason) = self.queue.admit(out, running) {
            self.router.attack_refused(out);
            #[cfg(debug_assertions)]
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
                    // DEV chain profile: what the page sends a seated unit on Windows passes (a built-in's
                    // params, a SYNTH's levels, bypass, the lamp, and each kind's IN FX row: one arm per kind).
                    #[cfg(debug_assertions)]
                    if host.core.chain
                        && (matches!(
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
                        }))
                    {
                        continue;
                    }
                    return Err("plug-in chains are unavailable on JACK".into())
                }
                #[cfg(debug_assertions)]
                InputItem::Input(InputEvent::PickSynth { .. }) if !host.core.chain => {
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
                        #[cfg(debug_assertions)]
                        InputEvent::PickSynth { slot, unit, instrument } => {
                            self.router.pick(slot, unit, instrument, &mut out)
                        }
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
