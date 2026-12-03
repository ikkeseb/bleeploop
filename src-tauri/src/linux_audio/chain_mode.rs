//! OWNS: the JACK host's side of the shared chain commands (`engine_io/chain_cmds.rs`), included there as
//! `mode`: the one `EngineApp` the `chain_*` wrappers reach through `engine()`, set once per process and
//! only in the test chain profile (`Core::chain`), as the Windows app's is in engine mode
//! (`engine_io/mode.rs`). The legacy slots keep their own table (`plugins::Slots`).
//!
//! The JACK chain profile seats less than the Windows chain: ECHO and RING MOD among the built-ins, and
//! CLAP or VST3 audio effects the scan knows. [`Guarded`] refuses the rest before `Chains` builds anything,
//! and removes a plugin that activated as a source after all ([`effects_only`]).

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use lf_engine::{UnitId, UnitKind, SLOT_COUNT};

use super::chain::{PluginRef, UnitSpec};
use super::chain_cmds::{Added, Chains, Open, Reloaded};
use super::plugins::EngineSlot;
use super::EngineHost;
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::ToneStore;
use crate::host::unit_owner::LoadFail;
use crate::host::PluginHostState;

static APP: OnceLock<EngineApp> = OnceLock::new();

/// The chain host's handles, for the `chain_*` commands.
pub(crate) struct EngineApp {
    host: EngineHost,
    /// The run exclusion with the legacy slots (`Chains` refuses an add beside a loaded one). The test
    /// chain profile never loads a legacy slot (`Slots::reserve`), so this table stays empty.
    pub(super) slots: Mutex<[EngineSlot; SLOT_COUNT]>,
    pub(super) chains: Guarded,
    /// `None` without an app-local data folder: plugins then load at their defaults and keep nothing.
    /// A clone of the legacy slots' store (clones share their entries).
    pub(super) tones: Option<ToneStore>,
}

impl EngineApp {
    /// Set the chain host up over `host`: once per process, and only in the test chain profile. A second
    /// call is ignored. `data`: the app-local data folder, where the scan's cache and the player's plugin
    /// folders live (`Guarded`'s check).
    pub(super) fn setup(host: EngineHost, tones: Option<ToneStore>, data: Option<PathBuf>) {
        if !host.core.chain {
            return;
        }
        let app = EngineApp {
            host,
            slots: Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)),
            chains: Guarded { chains: Chains::new(), data },
            tones,
        };
        if APP.set(app).is_err() {
            log::error!("[engine_io] the JACK chain host was set up twice; the second is ignored");
        }
    }

    pub(super) fn host(&self) -> Result<EngineHost, String> {
        Ok(self.host.clone())
    }

    /// JACK runs no native MIDI host (the page sends its notes through `input_send`), so nothing keeps a
    /// pick to forget: always the error the Windows app answers when native MIDI does not run.
    pub(super) fn with_midi<R>(&self, _f: impl FnOnce(&MidiHost) -> R) -> Result<R, String> {
        Err("native MIDI is not running".to_string())
    }
}

/// What `EngineApp::with_midi` would hand a call: never made on JACK.
pub(crate) struct MidiHost;

impl MidiHost {
    pub(crate) fn forget_picks(&self, _slot: Option<u8>, _unit: UnitId) {}
}

/// The chain host, or why there is none (outside the test chain profile).
pub(crate) fn engine() -> Result<&'static EngineApp, String> {
    APP.get().ok_or_else(|| "the JACK chain host runs only in the test chain profile".to_string())
}

/// `Chains` behind the JACK profile's check on what may enter: its own `add` and `reload` (an inherent
/// method wins over the deref, so the shared wrappers call these), every other call passed through.
pub(crate) struct Guarded {
    chains: Chains,
    /// The app-local data folder: the scan's cache and the player's folders (`host/commands.rs`).
    data: Option<PathBuf>,
}

impl Deref for Guarded {
    type Target = Chains;
    fn deref(&self) -> &Chains {
        &self.chains
    }
}

impl Guarded {
    /// [`Chains::add`] for a unit the JACK profile seats. A plugin spec without its plugin passes on, for
    /// `Chains` to refuse as it does on Windows.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        slots: &Mutex<[EngineSlot; SLOT_COUNT]>,
        tones: Option<&ToneStore>,
        slot: usize,
        unit: UnitId,
        spec: UnitSpec,
        at: usize,
        tone_token: Option<u32>,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<Added, String> {
        match (spec.kind, &spec.plugin) {
            (UnitKind::Plugin, Some(plugin)) => self.check_plugin(plugin)?,
            (UnitKind::Plugin, None) | (UnitKind::Echo | UnitKind::Ring, _) => {}
            _ => return Err("the JACK chain supports ECHO, RING MOD and external effects".into()),
        }
        let added = self.chains.add(host, doc, slots, tones, slot, unit, spec, at, tone_token, sink, open);
        effects_only(&self.chains, host, doc, unit, added)
    }

    /// [`Chains::reload`] for a plugin the JACK profile seats.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reload<E: Into<LoadFail>>(
        &self,
        host: &EngineHost,
        doc: (&PluginHostState, u32),
        tones: Option<&ToneStore>,
        unit: UnitId,
        plugin: PluginRef,
        since: u64,
        tone_token: u32,
        sink: EventSink,
        open: Open<'_, E>,
    ) -> Result<Reloaded, String> {
        self.check_plugin(&plugin)?;
        let reloaded = self.chains.reload(host, doc, tones, unit, plugin, since, tone_token, sink, open);
        effects_only(&self.chains, host, doc, unit, reloaded)
    }

    /// A CLAP or VST3 audio effect, as the scan reads the bundle at `plugin.path` now (from its cache
    /// where the binary is unchanged, else in a scan child): no foreign code runs in the app for it.
    fn check_plugin(&self, plugin: &PluginRef) -> Result<(), String> {
        PluginFormat::from_name(&plugin.format)
            .filter(|f| matches!(f, PluginFormat::Clap | PluginFormat::Vst3))
            .ok_or("the JACK chain supports CLAP and VST3 effects")?;
        let cache = self.data.as_ref().map(|dir| dir.join("plugin-scan.json"));
        let folders = self.data.as_ref().map(|dir| dir.join(crate::host::FOLDERS_FILE));
        let found = crate::host::scan_paths(cache.as_deref(), folders.as_deref(), std::slice::from_ref(&plugin.path))?;
        found
            .iter()
            .any(|p| p.path == plugin.path && p.format == plugin.format && p.id == plugin.id && p.is_effect == Some(true))
            .then_some(())
            .ok_or_else(|| "the plugin is not a scanned audio effect".to_string())
    }
}

/// What the JACK chain answers a plugin that activated as a source.
const SOURCE_REFUSED: &str = "the plugin activates as an instrument (no audio input); the JACK chain seats effects only";

/// `chains`' answer to an add or a reload of `unit`, refused when the plugin activated as a source: the
/// scan's effect tag ([`Guarded::check_plugin`]) is the bundle's word, while the owner seats by the
/// activated processor's audio inputs (a CLAP tagged `audio-effect` with none comes up a source). The
/// role is known only once the owner has activated and submitted it, so the unit is removed again
/// (its plate and its owner go with it) and the add answers why.
pub(super) fn effects_only<T>(chains: &Chains, host: &EngineHost, doc: (&PluginHostState, u32), unit: UnitId, answer: Result<T, String>) -> Result<T, String> {
    let answer = answer?;
    let source = {
        let state = host.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state.model.find_plate(unit).is_some_and(|(_, p)| p.source || p.reload_activated.as_ref().is_some_and(|a| a.source))
    };
    if !source {
        return Ok(answer);
    }
    log::warn!("[plugin_host] unit {unit}: {SOURCE_REFUSED}");
    match chains.remove(host, doc, unit) {
        Ok(()) => Err(SOURCE_REFUSED.into()),
        Err(why) => Err(format!("{SOURCE_REFUSED}, and its removal failed: {why}")),
    }
}
