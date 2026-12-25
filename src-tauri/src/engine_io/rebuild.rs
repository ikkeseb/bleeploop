//! OWNS: the engine swap, on both systems: a new engine in place of the old (another rate, a fault on
//! Windows), or none (a fault on JACK until its next open, the shutdown). The device owner's thread runs it
//! (`owner.rs`), on JACK whoever holds `Jack::run`.

use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use lf_engine::{Engine, EngineHandle, TimedCommand, SLOT_COUNT};

use super::{lock, unit_host, Core, Ends};

/// Put `new` in place of the engine there is, with no device running, and hand back the old one for the
/// caller to drop off the audio thread (`None` when there was none, or when a unit panicked on its way out
/// and the old engine was leaked: `evict`). The old engine's units go to their plugin owners: pending
/// installs land first, then every unit is evicted into `Core::evicted` (`SlotHost::take_evicted`). Every
/// port is held across the swap, so a plugin owner cannot slip an install into the old engine, and the new
/// terms are published before any unit is handed back, so its owner re-activates it at them. The input
/// path's handshake brackets it ([`super::RebuildHook`]: paused first, told the new generation before the
/// replay, resumed after it).
///
/// With no `new` engine the generation goes up all the same. Each owner holds its box until the next
/// engine's terms (`UnitHost::terms` is `None` without a port), and what the old engine applied, and the
/// commands it never took, wait in the settings and the gate for that one's replay.
pub(crate) fn swap_engine(core: &Core, new: Option<(Engine, EngineHandle)>) -> Option<Engine> {
    // Before any lock here: the hook takes its own, which comes before `settings`.
    let hook = lock(&core.rebuild_hook).clone();
    if let Some(hook) = &hook {
        hook.pause();
    }
    let mut ports = core.ports.each_ref().map(lock);
    let (engine, slots, new_ends) = match new {
        Some((engine, handle)) => {
            let (rate, max_block) = (engine.config().sample_rate, engine.config().max_block);
            core.rate.store(rate, Relaxed);
            core.max_block.store(max_block as u32, Relaxed);
            let EngineHandle { commands, events, slots, overview, session, scope, tuner, unit_meters } = handle;
            let scope_bin = lf_engine::scope::scope_bin_frames(rate) as u32;
            let ends = Ends { commands, pushed: 0, events, overview, session: Some(session), scope, scope_bin, tuner, rate, unit_meters };
            (Some(engine), slots.map(Some), Some(ends))
        }
        None => (None, [const { None }; SLOT_COUNT], None),
    };
    // Never dropped in here: handed back at the end, or leaked when a unit panicked on its way out (`evict`).
    let mut old = {
        let mut rt = lock(&core.rt);
        rt.faulted = false;
        core.fault.store(false, Relaxed);
        std::mem::replace(&mut rt.engine, engine).map(ManuallyDrop::new)
    };
    core.rt.clear_poison();
    // What it applied, read as it left the audio thread, before `rebuild_handoff`.
    let applied = old.as_deref().and_then(Engine::applied_mixes);
    let transport = old.as_deref().and_then(|e| e.applied_meter().map(|meter| (e.clock().bpm(), meter)));
    let unsent: Vec<_> = old.as_deref().map(|e| e.unsent_toggles().collect()).unwrap_or_default();
    // The generation this swap makes (only the swapping thread raises it).
    let generation = core.engine_gen.load(Acquire) + 1;
    let clean = match old.as_deref_mut() {
        Some(old) => unit_host::rebuild_handoff(core, &mut ports, old, generation),
        None => {
            unit_host::begin_first_engine(core, generation);
            true
        }
    };
    for (port, new) in ports.iter_mut().zip(slots) {
        **port = new;
    }
    // What the input path still meant to send (the note target, the wheels, unit commands) joins
    // the memory and gate before the replay.
    let unsent_input = hook.as_ref().map(|hook| hook.rebuild(generation)).unwrap_or_default();
    {
        // The kept settings go in first, in order: they apply at the new engine's first block. Taken
        // before `ends`, as a sender takes them, so no batch splits around the replay. The old engine's
        // last mixes join them first, so the replay is the mix it applied: what its event ring still
        // holds, then each lane's mix read from the engine itself (off the audio thread now), which a
        // full ring may have refused (read before `evict`, so a leaked engine's counts too). One that
        // has not taken all the commands queued ahead of its first block reads as nothing (its replay
        // is not all applied). Its other events go with it, as its loops do.
        let mut settings = lock(&core.settings);
        let mut ends = lock(&core.ends);
        // Its ring is peeked here, under both, in the section that replaces its ends: a send waits for
        // that and goes to the new ring, so no tempo, meter or unit command lands in the old ring unread.
        let unapplied: Vec<_> = old.as_deref_mut().map(|e| e.unapplied_transport().collect()).unwrap_or_default();
        let unapplied_units: Vec<_> = old.as_deref_mut().map(|e| e.unapplied_unit_commands().collect()).unwrap_or_default();
        let gen = core.engine_gen.load(Acquire);
        {
            let mut stash = lock(&core.stash);
            stash.reset(generation);
            let mut state = lock(&core.state);
            if let Some(ends) = ends.as_mut() {
                super::drain(&mut settings, &mut state, &mut ends.events, gen, &core.chain_protocol_errors, |_| {});
            }
            state.gate.on_rebuild(unapplied_units, unsent_input.iter().copied());
        }
        if let Some((frame, mixes)) = applied {
            for (lane, mix) in mixes.iter().enumerate() {
                settings.mixed(gen, frame, lane as u8, mix);
            }
        }
        // Its tempo and meter as applied, which a full ring may have kept from the feed too.
        if let Some((bpm, meter)) = transport {
            settings.transported(gen, bpm, meter);
        }
        // A tempo or meter it was sent and never applied (a change while the device was stopped, or
        // during this swap): kept as sent, for the new engine to weigh.
        for command in &unapplied {
            settings.unapplied(command);
        }
        // The answers its full ring refused, owed at each setting's applied value: newer than any it
        // drained.
        for (toggle, on) in unsent {
            settings.toggled(gen, toggle, on);
        }
        for command in &unsent_input {
            settings.record(command);
        }
        *ends = new_ends;
        let replay: Vec<_> = settings.replay().collect();
        let made = core.engine_gen.fetch_add(1, Release) + 1;
        debug_assert_eq!(made, generation, "another thread raised the engine generation mid-swap");
        settings.follow(made);
        if let Some(ends) = ends.as_mut() {
            for command in replay {
                if ends.commands.push(TimedCommand { frame: None, command }).is_err() {
                    core.counters.commands_full.fetch_add(1, Relaxed);
                } else {
                    ends.pushed += 1;
                    settings.pushed(&command);
                }
            }
        }
    }
    if let Some(hook) = hook {
        hook.resume();
    }
    old.filter(|_| clean).map(ManuallyDrop::into_inner)
}

/// The shutdown's: no engine, its units back with their owners, and no terms any more.
pub(crate) fn end_engine(core: &Core) {
    drop(swap_engine(core, None));
    core.rate.store(0, Relaxed);
    core.max_block.store(0, Relaxed);
}
