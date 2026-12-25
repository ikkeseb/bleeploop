//! Native audio devices (cpal, WASAPI-shared): the lists the device pickers show
//! (`plugin_list_input_devices`, `plugin_list_output_devices`) and the WASAPI capture pick the engine's device side opens
//! (`engine_io::cpal_driver`). ASIO does not come through here: the engine builds both directions
//! from the startup-cached duplex driver (`audio_output::asio_cache`).
#![cfg(windows)]

use cpal::traits::{DeviceTrait, HostTrait};

use crate::host::AudioDevice;

/// The WASAPI-shared capture (`input`) or playback devices. Opens NO stream, so it is safe to call directly
/// off the command thread. `id` is the stable cpal `DeviceId` string (`host.device_by_id` takes it back). A
/// device that does not say its name, id or channels is listed with what it lacks.
pub fn list_devices(input: bool) -> Result<Vec<AudioDevice>, String> {
    let host = cpal::default_host();
    let devices: Vec<cpal::Device> = if input {
        host.input_devices().map_err(|e| format!("cpal input_devices: {e}"))?.collect()
    } else {
        host.output_devices().map_err(|e| format!("cpal output_devices: {e}"))?.collect()
    };
    let listed = devices.into_iter().map(|dev| {
        let unnamed = if input { "Unknown input" } else { "Unknown output" };
        let name = dev.description().map_or_else(|_| unnamed.to_string(), |d| d.to_string());
        let id = dev.id().map_or_else(|_| name.clone(), |i| i.to_string());
        let config = if input { dev.default_input_config() } else { dev.default_output_config() };
        AudioDevice { id, name, channels: config.map_or(0, |c| u32::from(c.channels())) }
    });
    Ok(listed.collect())
}

/// Pick the WASAPI capture device (None = default). The ASIO low-latency tier does NOT go through here —
/// it uses the startup-cached duplex device (`audio_output::asio_cache()`) shared with the output, so
/// capture + playback ride ONE full-duplex driver (one clock); the single ASIO driver can't be
/// re-resolved once a stream holds it.
pub(crate) fn pick_input_device(device_id: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    match device_id {
        Some(id) => {
            let parsed = id.parse().map_err(|_| format!("bad cpal device id: {id}"))?;
            host.device_by_id(&parsed)
                .ok_or_else(|| format!("cpal device_by_id({id}): not found"))
        }
        None => host
            .default_input_device()
            .ok_or_else(|| "no default input device".to_string()),
    }
}
