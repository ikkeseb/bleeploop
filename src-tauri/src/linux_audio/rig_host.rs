//! The JACK chain profile's restore host: the shared [`AppHost`] (`engine_io/rig/host.rs`) behind the
//! profile's rule on what it seats, which the restore's add would otherwise pass (it calls
//! `Chains::add_as_host`, never `mode::Guarded::add`).
//!
//! - **The scan** answers only a CLAP or a VST3 the bundle tags as an audio effect: anything else then
//!   reads "not in this launch's plugin scan" in the shared restore, held at its place and kept in the
//!   record.
//! - **The add** refuses, before the mint, a unit the profile does not seat (a built-in other than ECHO
//!   or RING MOD, a plugin of another format: `mode::Guarded::seats`, the player's rule):
//!   `AddFail::Host` with `Retry::Launch`, so the restore holds it at its place, keeps it in the record
//!   and logs it once (`lf_rig::Restore`). A plugin the scan tags an effect that activates as a source
//!   is refused at its first submit (`unit_host::HostState::effects_only`); its add answers
//!   `AddFail::Seat`, which the restore holds the same way (the unit owner's class for a seat refused
//!   before the unit ever seated, `host/unit_owner.rs`), so the wrapper passes it on as it is. Its
//!   failed plate stays (`UnitHost::failed` removes only the player's add's): gone, it would read to the
//!   restore as the player's removal and drop the unit from the record.
//! - Everything else (the seed and its barrier, the device, the latch, the forget, what the writer
//!   reads) is the shared host's.

use std::time::Duration;

use lf_engine::UnitKind;
use lf_rig::{AddFail, AddOk, InstallToken, Place, PluginRefView, Retry, RigView, UnitBody, UnitId, UnitRecord, Volumes};

use super::mode::Guarded;
use super::rig::host::AppHost;
use super::rig::{Forgot, RestoreHost, RigModel, SeedTaken};
use crate::host::engine_slot::PluginFormat;
use crate::host::unit_owner::LoadGate;
use crate::host::PluginDescriptor;

/// The plugin scan the restore reads: `paths` in, the bundles found (`mode::scan_in` in the app, a list
/// in a test).
pub(super) type Scan = Box<dyn Fn(&[String]) -> Result<Vec<PluginDescriptor>, String> + Send + Sync>;

/// The JACK profile's [`RestoreHost`] (the module doc).
pub(crate) struct JackRestore {
    host: AppHost,
    scan: Scan,
}

impl JackRestore {
    pub(super) fn new(host: AppHost, scan: Scan) -> JackRestore {
        JackRestore { host, scan }
    }

    /// Test-only: the shared host it wraps.
    #[cfg(test)]
    pub(super) fn shared(&self) -> &AppHost {
        &self.host
    }
}

/// What the scan found that the JACK profile seats, by identity.
fn seated_effects(found: Vec<PluginDescriptor>) -> Vec<PluginRefView> {
    found
        .into_iter()
        .filter(|d| d.is_effect == Some(true) && matches!(PluginFormat::from_name(&d.format), Some(PluginFormat::Clap | PluginFormat::Vst3)))
        .map(|d| PluginRefView { format: d.format, path: d.path, id: d.id })
        .collect()
}

impl RigModel for JackRestore {
    fn gains(&self) -> Volumes {
        RigModel::gains(&self.host)
    }

    fn view(&self) -> RigView {
        RigModel::view(&self.host)
    }

    fn wait_feed(&self) {
        RigModel::wait_feed(&self.host);
    }
}

impl RestoreHost for JackRestore {
    fn seed(&self, volumes: [f64; 2]) -> bool {
        self.host.seed(volumes)
    }

    fn wait_taken(&self, within: Duration) -> SeedTaken {
        self.host.wait_taken(within)
    }

    fn device(&self) -> Option<u64> {
        self.host.device()
    }

    fn scan(&self, paths: &[String]) -> Vec<PluginRefView> {
        match (self.scan)(paths) {
            Ok(found) => seated_effects(found),
            Err(why) => {
                log::warn!("[rig] the restore's plugin scan failed ({why}); its plugins are held for a later launch");
                Vec::new()
            }
        }
    }

    fn add_gated(&self, slot: usize, id: UnitId, unit: &UnitRecord, place: &Place, gate: Option<LoadGate>) -> Result<AddOk, AddFail> {
        let (kind, format) = match &unit.body {
            UnitBody::Plugin(p) => (UnitKind::Plugin, Some(p.plugin.format.as_str())),
            UnitBody::Builtin { kind, .. } => (*kind, None),
        };
        if let Err(why) = Guarded::seats(kind, format) {
            return Err(AddFail::Host { why, retry: Retry::Launch, token: None });
        }
        self.host.add_gated(slot, id, unit, place, gate)
    }

    fn exited(&self, token: InstallToken) -> bool {
        self.host.exited(token)
    }

    fn forget(&self, id: UnitId) -> Forgot {
        self.host.forget(id)
    }
}
