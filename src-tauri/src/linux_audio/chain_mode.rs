//! OWNS: the JACK host's side of the shared chain commands (`engine_io/chain_cmds.rs`), included there as
//! `mode`: the one `EngineApp` the `chain_*` wrappers reach through `engine()`, set once per process and
//! only in the test chain profile (`test_chain_enabled`), as the Windows app's is in engine mode
//! (`engine_io/mode.rs`). The legacy slots keep their own table (`plugins::Slots`).

use std::sync::{Mutex, OnceLock};

use lf_engine::{UnitId, SLOT_COUNT};

use super::chain_cmds::Chains;
use super::plugins::EngineSlot;
use super::EngineHost;
use crate::host::tone::ToneStore;

static APP: OnceLock<EngineApp> = OnceLock::new();

/// The chain host's handles, for the `chain_*` commands.
pub(crate) struct EngineApp {
    host: EngineHost,
    /// The run exclusion with the legacy slots (`Chains` refuses an add beside a loaded one). The test
    /// chain profile never loads a legacy slot (`Slots::reserve`), so this table stays empty.
    pub(super) slots: Mutex<[EngineSlot; SLOT_COUNT]>,
    pub(super) chains: Chains,
    /// `None` without an app-local data folder: plugins then load at their defaults and keep nothing.
    /// A clone of the legacy slots' store (clones share their entries).
    pub(super) tones: Option<ToneStore>,
}

impl EngineApp {
    /// Set the chain host up over `host`: once per process, and only in the test chain profile. A second
    /// call is ignored.
    pub(super) fn setup(host: EngineHost, tones: Option<ToneStore>) {
        if !super::test_chain_enabled() {
            return;
        }
        let app = EngineApp {
            host,
            slots: Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)),
            chains: Chains::new(),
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
