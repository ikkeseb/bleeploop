//! CLAP effect wrapper for the engine's guitar amp and cabinet, with its pedal, gate and input trim.
//! The parameter table is `params`; the editor (Linux) is `gui`.

#[cfg(target_os = "linux")]
mod gui;
mod params;

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::{ptr, slice};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    clap_event_param_value, clap_input_events, clap_output_events, CLAP_CORE_EVENT_SPACE_ID,
    CLAP_EVENT_PARAM_VALUE,
};
use clap_sys::ext::audio_ports::{
    clap_audio_port_info, clap_plugin_audio_ports, CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS,
    CLAP_PORT_STEREO,
};
use clap_sys::ext::latency::{clap_plugin_latency, CLAP_EXT_LATENCY};
use clap_sys::ext::params::{
    clap_host_params, clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS,
    CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_RESCAN_VALUES,
};
use clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::plugin_features::{
    CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_DISTORTION, CLAP_PLUGIN_FEATURE_STEREO,
};
use clap_sys::process::{
    clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR,
};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::{clap_version_is_compatible, CLAP_VERSION};
use lf_engine::dsp::ambience::AmbienceParams;
use lf_engine::dsp::amp::{Amp, AmpParams, AmpVoice};

use params::*;

const PLUGIN_ID: &CStr = c"dev.bleeploop.amp";
const MAX_FRAMES: u32 = 1 << 20;

struct Features([*const c_char; 4]);
// SAFETY: all non-null pointers refer to static, immutable strings.
unsafe impl Sync for Features {}
static FEATURES: Features = Features([
    CLAP_PLUGIN_FEATURE_AUDIO_EFFECT.as_ptr(),
    CLAP_PLUGIN_FEATURE_STEREO.as_ptr(),
    CLAP_PLUGIN_FEATURE_DISTORTION.as_ptr(),
    ptr::null(),
]);

static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: PLUGIN_ID.as_ptr(),
    name: c"BleepLoop Amp".as_ptr(),
    vendor: c"BleepLoop".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.0".as_ptr(),
    description: c"Guitar amp and cabinet".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

fn param_index(id: clap_id) -> Option<usize> {
    let index = id.checked_sub(1)? as usize;
    (index < PARAM_COUNT).then_some(index)
}

struct Instance {
    plugin: clap_plugin,
    host: *const clap_host,
    values: [AtomicU64; PARAM_COUNT],
    latency: AtomicU32,
    // CLAP serializes process/reset with activation and deactivation for this instance.
    // Main-thread parameter and state calls only share the atomics with the audio thread.
    audio: UnsafeCell<Option<Audio>>,
    #[cfg(target_os = "linux")]
    link: gui::link::Link,
    /// Main thread only.
    #[cfg(target_os = "linux")]
    editor: gui::Slot,
}

impl Instance {
    unsafe fn get<'a>(plugin: *const clap_plugin) -> Option<&'a Self> {
        unsafe { plugin.as_ref()?.plugin_data.cast::<Self>().as_ref() }
    }

    fn values(&self) -> [f64; PARAM_COUNT] {
        self.values
            .each_ref()
            .map(|v| f64::from_bits(v.load(Relaxed)))
    }

    fn set(&self, index: usize, value: f64) {
        self.values[index].store(value.to_bits(), Relaxed);
    }

    /// A value from the host. One for a knob the player is holding is dropped, so it cannot jump
    /// back under their hand.
    fn host_set(&self, index: usize, value: f64) -> bool {
        #[cfg(target_os = "linux")]
        if self.link.is_held(index) {
            return false;
        }
        self.set(index, value);
        true
    }

    /// Send the editor's queued edits to `out`.
    ///
    /// # Safety
    /// Only from `process` or `params.flush`, with that call's list.
    unsafe fn send_edits(&self, out: *const clap_output_events) {
        #[cfg(target_os = "linux")]
        unsafe {
            self.link.drain(out, |index| {
                f64::from_bits(self.values[index].load(Relaxed))
            })
        };
        #[cfg(not(target_os = "linux"))]
        let _ = out;
    }

    /// The host's table for extension `id`, copied. `T` must be the type CLAP gives that id.
    unsafe fn host_extension<T: Copy>(&self, id: &CStr) -> Option<T> {
        let get_extension = unsafe { (*self.host).get_extension }?;
        let extension = unsafe { get_extension(self.host, id.as_ptr()) };
        unsafe { extension.cast::<T>().as_ref() }.copied()
    }

    unsafe fn rescan_values(&self) {
        let params: Option<clap_host_params> = unsafe { self.host_extension(CLAP_EXT_PARAMS) };
        if let Some(rescan) = params.and_then(|params| params.rescan) {
            unsafe { rescan(self.host, CLAP_PARAM_RESCAN_VALUES) };
        }
    }
}

fn amp_params(values: [f64; PARAM_COUNT]) -> AmpParams {
    let knob = |index: usize| values[index] as f32;
    AmpParams {
        gain: knob(GAIN),
        bass: knob(BASS),
        mid: knob(MID),
        treble: knob(TREBLE),
        level_db: knob(LEVEL),
        cab: values[CAB] == 1.0,
        drive_on: values[OD] == 1.0,
        drive: knob(OD_DRIVE),
        tone: knob(OD_TONE),
        od_level: knob(OD_LEVEL),
        gate: knob(GATE),
        input_db: knob(INPUT),
        voice: match values[VOICE] as usize {
            0 => AmpVoice::Classic,
            1 => AmpVoice::Clean,
            2 => AmpVoice::Crunch,
            _ => AmpVoice::Lead,
        },
        ambience: AmbienceParams {
            delay_on: values[DELAY] == 1.0,
            delay_ms: knob(DELAY_TIME),
            delay_feedback: knob(DELAY_FEEDBACK),
            delay_mix: knob(DELAY_MIX),
            reverb_on: values[REVERB] == 1.0,
            reverb_size: knob(REVERB_SIZE),
            reverb_mix: knob(REVERB_MIX),
        },
    }
}

/// Iterates global value changes in host order. Validate the header before reading its payload.
unsafe fn param_events(events: *const clap_input_events, mut apply: impl FnMut(usize, usize, f64)) {
    let Some(list) = (unsafe { events.as_ref() }) else {
        return;
    };
    let (Some(size), Some(get)) = (list.size, list.get) else {
        return;
    };
    for i in 0..unsafe { size(events) } {
        let event = unsafe { get(events, i) };
        let Some(header) = (unsafe { event.as_ref() }) else {
            continue;
        };
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID
            || header.type_ != CLAP_EVENT_PARAM_VALUE
            || (header.size as usize) < size_of::<clap_event_param_value>()
            || !event.cast::<clap_event_param_value>().is_aligned()
        {
            continue;
        }
        let value = unsafe { &*event.cast::<clap_event_param_value>() };
        if (value.note_id, value.port_index, value.channel, value.key) != (-1, -1, -1, -1) {
            continue;
        }
        if let Some(index) = param_index(value.param_id) {
            if let Some(plain) = PARAMS[index].normalize(value.value) {
                apply(header.time as usize, index, plain);
            }
        }
    }
}

// CLAP provides initialized f32 input storage and writable f32 output storage for each channel.
// A mono port yields the same pointer twice so the DSP can keep its two-channel contract.
unsafe fn channels(port: *const clap_audio_buffer) -> Option<[*mut f32; 2]> {
    let port = unsafe { port.as_ref()? };
    if !matches!(port.channel_count, 1 | 2) || port.data32.is_null() {
        return None;
    }
    let [left, right] = unsafe {
        [
            *port.data32,
            *port.data32.add(port.channel_count as usize - 1),
        ]
    };
    [left, right]
        .iter()
        .all(|p| !p.is_null() && p.is_aligned())
        .then_some([left, right])
}

fn scratch(frames: usize) -> Option<Vec<f32>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(frames).ok()?;
    buffer.resize(frames, 0.0);
    Some(buffer)
}

struct Audio {
    amp: Amp,
    input_copy: [Vec<f32>; 2],
    mono_output: Vec<f32>,
}

impl Audio {
    fn new(rate: u32, max_frames: usize) -> Option<Self> {
        Some(Self {
            amp: Amp::new(rate),
            input_copy: [scratch(max_frames)?, scratch(max_frames)?],
            mono_output: scratch(max_frames)?,
        })
    }

    unsafe fn render(&mut self, instance: &Instance, block: &clap_process) -> Option<()> {
        let frames = block.frames_count as usize;
        if frames > self.mono_output.len() || block.audio_outputs_count != 1 {
            return None;
        }
        let [left, right] = unsafe { channels(block.audio_outputs)? };
        let bytes = frames * size_of::<f32>();
        let overlaps = |a: *mut f32, b: *mut f32| a.addr().abs_diff(b.addr()) < bytes;
        if left != right && overlaps(left, right) {
            return None;
        }

        let input = match block.audio_inputs_count {
            0 => {
                let silence = &mut self.input_copy[0][..frames];
                silence.fill(0.0);
                [&silence[..]; 2]
            }
            1 => {
                let mut input = unsafe { channels(block.audio_inputs)? };
                // Copy whole aliased inputs before any output write, including cross-channel aliases.
                for (src, scratch) in input.iter_mut().zip(&mut self.input_copy) {
                    if overlaps(*src, left) || overlaps(*src, right) {
                        unsafe { ptr::copy_nonoverlapping(*src, scratch.as_mut_ptr(), frames) };
                        *src = scratch.as_mut_ptr();
                    }
                }
                input.map(|src| unsafe { slice::from_raw_parts(src, frames) })
            }
            _ => return None,
        };
        let mono = left == right;
        // SAFETY: this is the process call, and the list is its own.
        unsafe { instance.send_edits(block.out_events) };
        #[cfg(target_os = "linux")]
        instance.link.publish_peak(0, input);
        let left = unsafe { output_slice(left, frames) };
        let right = if mono {
            &mut self.mono_output[..frames]
        } else {
            unsafe { output_slice(right, frames) }
        };

        let mut start = 0;
        let mut render = |amp: &mut Amp, from, to| {
            amp.process(
                [&input[0][from..to], &input[1][from..to]],
                [&mut left[from..to], &mut right[from..to]],
            );
        };
        // Sample main-thread values at the block boundary. Inside the block, only timed events
        // change this snapshot.
        let mut values = instance.values();
        self.amp.set_params(&amp_params(values));
        unsafe {
            param_events(block.in_events, |at, index, plain| {
                // Keep host order even when a timestamp falls outside the unrendered range.
                let at = at.clamp(start, frames);
                if at > start {
                    render(&mut self.amp, start, at);
                    start = at;
                }
                if instance.host_set(index, plain) {
                    values[index] = plain;
                    self.amp.set_params(&amp_params(values));
                }
            });
        }
        render(&mut self.amp, start, frames);
        #[cfg(target_os = "linux")]
        instance.link.publish_peak(1, [left, right]);

        // CLAP's constant-mask hint applies to the output this call produced.
        unsafe { (*block.audio_outputs).constant_mask = 0 };
        Some(())
    }
}

unsafe fn output_slice<'a>(output: *mut f32, frames: usize) -> &'a mut [f32] {
    // The host may give us uninitialized storage. Initialize it before borrowing it as f32s.
    unsafe {
        output.write_bytes(0, frames);
        slice::from_raw_parts_mut(output, frames)
    }
}

/// Keep Rust unwinding inside the ABI boundary. Constant and no-op callbacks are panic-free.
fn ffi_or<T>(fallback: T, call: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(value) => value,
        Err(payload) => {
            // A panic payload can itself panic on drop.
            std::mem::forget(payload);
            fallback
        }
    }
}

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    ffi_or(false, || unsafe { Instance::get(plugin).is_some() })
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    ffi_or((), || {
        if let Some(plugin) = unsafe { plugin.as_ref() } {
            if !plugin.plugin_data.is_null() {
                // A host that skipped `gui.destroy` still gets its registrations back.
                #[cfg(target_os = "linux")]
                gui::close(unsafe { &*plugin.plugin_data.cast::<Instance>() });
                unsafe { drop(Box::from_raw(plugin.plugin_data.cast::<Instance>())) };
            }
        }
    });
}

unsafe extern "C" fn activate(plugin: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    ffi_or(false, || {
        let Some(instance) = (unsafe { Instance::get(plugin) }) else {
            return false;
        };
        if !(1.0..=f64::from(u32::MAX)).contains(&rate) || min == 0 || min > max || max > MAX_FRAMES
        {
            return false;
        }
        let slot = unsafe { &mut *instance.audio.get() };
        if slot.is_some() {
            return false;
        }
        let Some(mut audio) = Audio::new(rate.round() as u32, max as usize) else {
            return false;
        };
        audio.amp.set_params(&amp_params(instance.values()));
        audio.amp.reset();
        instance.latency.store(audio.amp.latency(), Relaxed);
        *slot = Some(audio);
        true
    })
}

unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    ffi_or((), || {
        if let Some(instance) = unsafe { Instance::get(plugin) } {
            unsafe { *instance.audio.get() = None };
            instance.latency.store(0, Relaxed);
        }
    });
}

unsafe extern "C" fn start_processing(plugin: *const clap_plugin) -> bool {
    ffi_or(false, || unsafe {
        Instance::get(plugin).is_some_and(|instance| (*instance.audio.get()).is_some())
    })
}

unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}

unsafe extern "C" fn reset(plugin: *const clap_plugin) {
    ffi_or((), || {
        if let Some(instance) = unsafe { Instance::get(plugin) } {
            if let Some(audio) = unsafe { &mut *instance.audio.get() } {
                audio.amp.set_params(&amp_params(instance.values()));
                audio.amp.reset();
            }
        }
    });
}

unsafe extern "C" fn process(
    plugin: *const clap_plugin,
    block: *const clap_process,
) -> clap_process_status {
    ffi_or(CLAP_PROCESS_ERROR, || {
        let (Some(instance), Some(block)) =
            (unsafe { Instance::get(plugin) }, unsafe { block.as_ref() })
        else {
            return CLAP_PROCESS_ERROR;
        };
        let Some(audio) = (unsafe { &mut *instance.audio.get() }) else {
            return CLAP_PROCESS_ERROR;
        };
        if unsafe { audio.render(instance, block) }.is_some() {
            CLAP_PROCESS_CONTINUE
        } else {
            CLAP_PROCESS_ERROR
        }
    })
}

unsafe extern "C" fn on_main_thread(_: *const clap_plugin) {}

unsafe extern "C" fn ports_count(_: *const clap_plugin, _: bool) -> u32 {
    1
}

unsafe extern "C" fn ports_get(
    _: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    ffi_or(false, || {
        if index != 0 || info.is_null() {
            return false;
        }
        let (id, pair, name) = if is_input {
            (0, 1, c"Input")
        } else {
            (1, 0, c"Output")
        };
        unsafe {
            info.write(clap_audio_port_info {
                id,
                name: clap_name(name),
                flags: CLAP_AUDIO_PORT_IS_MAIN,
                channel_count: 2,
                port_type: CLAP_PORT_STEREO.as_ptr(),
                in_place_pair: pair,
            });
        }
        true
    })
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(ports_count),
    get: Some(ports_get),
};

fn clap_name<const N: usize>(name: &CStr) -> [c_char; N] {
    let mut out = [0; N];
    for (dest, &src) in out
        .iter_mut()
        .take(N.saturating_sub(1))
        .zip(name.to_bytes())
    {
        *dest = src as c_char;
    }
    out
}

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    PARAM_COUNT as u32
}

unsafe extern "C" fn params_info(
    _: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    ffi_or(false, || {
        let Some(param) = PARAMS.get(index as usize) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let flags = CLAP_PARAM_IS_AUTOMATABLE
            | match param.kind {
                Kind::Switch => CLAP_PARAM_IS_STEPPED,
                Kind::Choice(_) => CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM,
                _ => 0,
            };
        unsafe {
            info.write(clap_param_info {
                id: index + 1,
                flags,
                cookie: ptr::null_mut(),
                name: clap_name(param.name),
                module: clap_name(c""),
                min_value: param.min,
                max_value: param.max,
                default_value: param.default,
            });
        }
        true
    })
}

unsafe extern "C" fn params_value(plugin: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    ffi_or(false, || {
        let (Some(instance), Some(index)) = (unsafe { Instance::get(plugin) }, param_index(id))
        else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        unsafe { out.write(f64::from_bits(instance.values[index].load(Relaxed))) };
        true
    })
}

unsafe extern "C" fn params_to_text(
    _: *const clap_plugin,
    id: clap_id,
    value: f64,
    out: *mut c_char,
    size: u32,
) -> bool {
    ffi_or(false, || {
        let Some(index) = param_index(id) else {
            return false;
        };
        let Some(value) = PARAMS[index].normalize(value) else {
            return false;
        };
        let text = PARAMS[index].text(value);
        if out.is_null() || text.len() >= size as usize {
            return false;
        }
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr().cast(), out, text.len());
            out.add(text.len()).write(0);
        }
        true
    })
}

unsafe extern "C" fn params_from_text(
    _: *const clap_plugin,
    id: clap_id,
    text: *const c_char,
    out: *mut f64,
) -> bool {
    ffi_or(false, || {
        let Some(index) = param_index(id) else {
            return false;
        };
        if text.is_null() || out.is_null() {
            return false;
        }
        let Ok(text) = (unsafe { CStr::from_ptr(text) }).to_str() else {
            return false;
        };
        let Some(value) = PARAMS[index].parse(text) else {
            return false;
        };
        unsafe { out.write(value) };
        true
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const clap_plugin,
    events: *const clap_input_events,
    out: *const clap_output_events,
) {
    ffi_or((), || {
        if let Some(instance) = unsafe { Instance::get(plugin) } {
            unsafe {
                instance.send_edits(out);
                param_events(events, |_, index, value| {
                    instance.host_set(index, value);
                });
            }
        }
    });
}

static PARAM_API: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

// Magic, little-endian u32 version, then little-endian f64 values in ID order: all of them in
// version 3, the first twelve in version 2, the first six in version 1.
const STATE_MAGIC: [u8; 4] = *b"LFAP";
const STATE_VERSION: u32 = 3;
const _: () = assert!(
    PARAM_COUNT == 20,
    "a new parameter needs a new state version"
);
const STATE_HEADER_SIZE: usize = 8;
const STATE_SIZE: usize = STATE_HEADER_SIZE + PARAM_COUNT * size_of::<f64>();

unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    ffi_or(false, || {
        let (Some(instance), Some(stream)) =
            (unsafe { Instance::get(plugin) }, unsafe { stream.as_ref() })
        else {
            return false;
        };
        let Some(write) = stream.write else {
            return false;
        };
        let mut bytes = [0; STATE_SIZE];
        bytes[..4].copy_from_slice(&STATE_MAGIC);
        bytes[4..STATE_HEADER_SIZE].copy_from_slice(&STATE_VERSION.to_le_bytes());
        for (dest, value) in bytes[STATE_HEADER_SIZE..]
            .chunks_exact_mut(8)
            .zip(instance.values())
        {
            dest.copy_from_slice(&value.to_le_bytes());
        }
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            let n = unsafe { write(stream, remaining.as_ptr().cast(), remaining.len() as u64) };
            if n <= 0 || n as u64 > remaining.len() as u64 {
                return false;
            }
            remaining = &remaining[n as usize..];
        }
        true
    })
}

unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    ffi_or(false, || {
        let (Some(instance), Some(stream)) =
            (unsafe { Instance::get(plugin) }, unsafe { stream.as_ref() })
        else {
            return false;
        };
        let Some(read) = stream.read else {
            return false;
        };
        let mut header = [0; STATE_HEADER_SIZE];
        let mut values = PARAMS.map(|param| param.default);
        let read_full = |mut bytes: &mut [u8]| {
            while !bytes.is_empty() {
                let n = unsafe { read(stream, bytes.as_mut_ptr().cast(), bytes.len() as u64) };
                if n <= 0 || n as u64 > bytes.len() as u64 {
                    return false;
                }
                bytes = &mut bytes[n as usize..];
            }
            true
        };
        if !read_full(&mut header) || header[..4] != STATE_MAGIC {
            return false;
        }
        let stored = match u32::from_le_bytes([header[4], header[5], header[6], header[7]]) {
            1 => 6,
            2 => 12,
            3 => 20,
            _ => return false,
        };
        // A sound saved before the voices plays the amp it was made on.
        if stored <= VOICE {
            values[VOICE] = 0.0;
        }
        for (value, param) in values.iter_mut().zip(&PARAMS).take(stored) {
            let mut bytes = [0; 8];
            if !read_full(&mut bytes) {
                return false;
            }
            let Some(plain) = param.normalize(f64::from_le_bytes(bytes)) else {
                return false;
            };
            *value = plain;
        }
        for (index, value) in values.into_iter().enumerate() {
            instance.set(index, value);
        }
        unsafe { instance.rescan_values() };
        true
    })
}

static STATE: clap_plugin_state = clap_plugin_state {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn latency(plugin: *const clap_plugin) -> u32 {
    ffi_or(0, || {
        unsafe { Instance::get(plugin) }.map_or(0, |p| p.latency.load(Relaxed))
    })
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency) };

unsafe extern "C" fn get_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    ffi_or(ptr::null(), || {
        if id.is_null() {
            return ptr::null();
        }
        let id = unsafe { CStr::from_ptr(id) };
        if id == CLAP_EXT_AUDIO_PORTS {
            ptr::from_ref(&AUDIO_PORTS).cast()
        } else if id == CLAP_EXT_PARAMS {
            ptr::from_ref(&PARAM_API).cast()
        } else if id == CLAP_EXT_STATE {
            ptr::from_ref(&STATE).cast()
        } else if id == CLAP_EXT_LATENCY {
            ptr::from_ref(&LATENCY).cast()
        } else {
            #[cfg(target_os = "linux")]
            return gui::extension(id);
            #[cfg(not(target_os = "linux"))]
            ptr::null()
        }
    })
}

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn factory_descriptor(
    _: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn factory_create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    ffi_or(ptr::null(), || {
        if id.is_null()
            || unsafe { CStr::from_ptr(id) } != PLUGIN_ID
            || !unsafe { host.as_ref() }
                .is_some_and(|host| clap_version_is_compatible(host.clap_version))
        {
            return ptr::null();
        }
        let instance = Box::into_raw(Box::new(Instance {
            plugin: clap_plugin {
                desc: &DESCRIPTOR,
                plugin_data: ptr::null_mut(),
                init: Some(init),
                destroy: Some(destroy),
                activate: Some(activate),
                deactivate: Some(deactivate),
                start_processing: Some(start_processing),
                stop_processing: Some(stop_processing),
                reset: Some(reset),
                process: Some(process),
                get_extension: Some(get_extension),
                on_main_thread: Some(on_main_thread),
            },
            host,
            values: PARAMS.map(|param| AtomicU64::new(param.default.to_bits())),
            latency: AtomicU32::new(0),
            audio: UnsafeCell::new(None),
            #[cfg(target_os = "linux")]
            link: gui::link::Link::new(),
            #[cfg(target_os = "linux")]
            editor: gui::Slot::default(),
        }));
        unsafe {
            (*instance).plugin.plugin_data = instance.cast();
            &raw const (*instance).plugin
        }
    })
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_factory(id: *const c_char) -> *const c_void {
    ffi_or(ptr::null(), || {
        if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
            ptr::from_ref(&FACTORY).cast()
        } else {
            ptr::null()
        }
    })
}

#[cfg(all(test, target_os = "linux"))]
mod edit_tests;

#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_factory),
};
