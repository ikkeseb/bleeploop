use std::ffi::{c_char, c_void, CStr};
use std::mem::MaybeUninit;
use std::{ptr, slice};

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::{
    clap_event_header, clap_event_param_value, clap_input_events, CLAP_CORE_EVENT_SPACE_ID,
    CLAP_EVENT_PARAM_VALUE,
};
use clap_sys::ext::audio_ports::{
    clap_audio_port_info, clap_plugin_audio_ports, CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS,
    CLAP_PORT_STEREO,
};
use clap_sys::ext::latency::{clap_plugin_latency, CLAP_EXT_LATENCY};
use clap_sys::ext::params::{
    clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE,
    CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_STEPPED,
};
use clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{
    clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR,
};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;
use lf_amp_clap::clap_entry;
use lf_engine::dsp::ambience::AmbienceParams;
use lf_engine::dsp::amp::{Amp, AmpParams, AmpVoice};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const PLUGIN_ID: &CStr = c"dev.bleeploop.amp";
const COUNT: usize = 20;
const DEFAULTS: [f64; COUNT] = [
    5.0, 5.0, 5.0, 5.0, 0.0, 1.0, 0.0, 2.0, 5.0, 5.0, 0.0, 0.0, // the amp
    0.0, // Classic
    0.0, 320.0, 2.4, 3.75, 0.0, 5.0, 3.2, // delay and reverb
];
const VOICE: usize = 12;
const RATE: u32 = 48_000;
const MAX_BLOCK: usize = 4096;

unsafe extern "C" fn host_noop(_: *const clap_host) {}

static HOST: clap_host = clap_host {
    clap_version: CLAP_VERSION,
    host_data: ptr::null_mut(),
    name: c"Amp test host".as_ptr(),
    vendor: c"BleepLoop".as_ptr(),
    url: c"".as_ptr(),
    version: c"0.1.0".as_ptr(),
    get_extension: None,
    request_restart: Some(host_noop),
    request_process: Some(host_noop),
    request_callback: Some(host_noop),
};

struct Plugin {
    raw: *const clap_plugin,
    active: bool,
}

impl Plugin {
    fn new() -> Self {
        unsafe {
            assert!(clap_entry.init.unwrap()(c"/BleepLoop Amp.clap".as_ptr()));
            let factory = clap_entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr());
            let factory = factory.cast::<clap_plugin_factory>().as_ref().unwrap();
            assert_eq!(factory.get_plugin_count.unwrap()(factory), 1);
            let raw = factory.create_plugin.unwrap()(factory, &HOST, PLUGIN_ID.as_ptr());
            assert!(!raw.is_null());
            assert!((*raw).init.unwrap()(raw));
            Self { raw, active: false }
        }
    }

    fn start(&mut self, rate: u32) {
        unsafe {
            assert!((*self.raw).activate.unwrap()(
                self.raw,
                rate.into(),
                1,
                MAX_BLOCK as u32
            ));
            assert!((*self.raw).start_processing.unwrap()(self.raw));
        }
        self.active = true;
    }

    fn running(rate: u32) -> Self {
        let mut plugin = Self::new();
        plugin.start(rate);
        plugin
    }

    fn reset(&self) {
        unsafe { (*self.raw).reset.unwrap()(self.raw) };
    }

    fn extension(&self, id: &CStr) -> *const c_void {
        unsafe { (*self.raw).get_extension.unwrap()(self.raw, id.as_ptr()) }
    }

    fn params(&self) -> &clap_plugin_params {
        unsafe {
            self.extension(CLAP_EXT_PARAMS)
                .cast::<clap_plugin_params>()
                .as_ref()
                .unwrap()
        }
    }

    fn state(&self) -> &clap_plugin_state {
        unsafe {
            self.extension(CLAP_EXT_STATE)
                .cast::<clap_plugin_state>()
                .as_ref()
                .unwrap()
        }
    }

    fn value(&self, id: u32) -> f64 {
        let mut value = f64::NAN;
        assert!(unsafe { self.params().get_value.unwrap()(self.raw, id, &mut value) });
        value
    }

    fn values(&self) -> [f64; COUNT] {
        std::array::from_fn(|i| self.value(i as u32 + 1))
    }

    fn flush(&self, changes: &[clap_event_param_value]) {
        let list = event_list(&changes);
        unsafe { self.params().flush.unwrap()(self.raw, &list, ptr::null()) };
    }

    fn call_process(&self, block: &clap_process) -> clap_process_status {
        let process = unsafe { (*self.raw).process.unwrap() };
        #[cfg(debug_assertions)]
        let before = assert_no_alloc::violation_count();
        let result = assert_no_alloc(|| unsafe { process(self.raw, block) });
        #[cfg(debug_assertions)]
        assert_eq!(
            assert_no_alloc::violation_count(),
            before,
            "the CLAP process callback allocated"
        );
        result
    }

    fn render_raw(
        &self,
        frames: usize,
        mut input: impl AsMut<[*mut f32]>,
        mut output: impl AsMut<[*mut f32]>,
        changes: &[clap_event_param_value],
    ) {
        let input = port(input.as_mut());
        let mut output = port(output.as_mut());
        let events = event_list(&changes);
        assert_eq!(
            self.call_process(&block(&input, &mut output, frames, &events)),
            CLAP_PROCESS_CONTINUE
        );
        assert_eq!(output.constant_mask, 0);
    }

    fn render(
        &self,
        input: [&[f32]; 2],
        output: [&mut [f32]; 2],
        changes: &[clap_event_param_value],
    ) {
        let frames = input[0].len();
        assert_eq!(frames, input[1].len());
        assert!(output.iter().all(|ch| ch.len() == frames));
        self.render_raw(
            frames,
            input.map(|ch| ch.as_ptr().cast_mut()),
            output.map(|ch| ch.as_mut_ptr()),
            changes,
        );
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe {
            let plugin = &*self.raw;
            if self.active {
                plugin.stop_processing.unwrap()(self.raw);
                plugin.deactivate.unwrap()(self.raw);
            }
            plugin.destroy.unwrap()(self.raw);
            clap_entry.deinit.unwrap()();
        }
    }
}

fn port(channels: &mut [*mut f32]) -> clap_audio_buffer {
    clap_audio_buffer {
        data32: channels.as_mut_ptr(),
        data64: ptr::null_mut(),
        channel_count: channels.len() as u32,
        latency: 0,
        constant_mask: 0,
    }
}

fn block(
    input: *const clap_audio_buffer,
    output: *mut clap_audio_buffer,
    frames: usize,
    events: *const clap_input_events,
) -> clap_process {
    clap_process {
        steady_time: -1,
        frames_count: frames as u32,
        transport: ptr::null(),
        audio_inputs: input,
        audio_outputs: output,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: events,
        out_events: ptr::null(),
    }
}

fn event(time: u32, id: u32, value: f64) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header {
            size: size_of::<clap_event_param_value>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: id,
        cookie: ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

fn event_list(events: &&[clap_event_param_value]) -> clap_input_events {
    unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
        let events = unsafe { *(*list).ctx.cast::<&[clap_event_param_value]>() };
        events.len() as u32
    }
    unsafe extern "C" fn get(
        list: *const clap_input_events,
        index: u32,
    ) -> *const clap_event_header {
        let events = unsafe { *(*list).ctx.cast::<&[clap_event_param_value]>() };
        events
            .get(index as usize)
            .map_or(ptr::null(), |event| ptr::from_ref(event).cast())
    }
    clap_input_events {
        ctx: ptr::from_ref(events).cast_mut().cast(),
        size: Some(size),
        get: Some(get),
    }
}

/// The amp a fresh plugin plays: the Classic voice at default knobs.
/// The engine amp at the plugin's defaults, which differ from `AmpParams::default()` in the pedal's
/// DRIVE only.
fn plugin_defaults() -> AmpParams {
    AmpParams {
        drive: DEFAULTS[7] as f32,
        ..AmpParams::default()
    }
}

fn fresh_amp(rate: u32) -> Amp {
    let mut amp = Amp::new(rate);
    amp.set_params(&plugin_defaults());
    amp.reset();
    amp
}

fn sine(rate: u32, frames: usize) -> [Vec<f32>; 2] {
    let w = std::f32::consts::TAU * 220.0 / rate as f32;
    [
        (0..frames).map(|i| 0.15 * (w * i as f32).sin()).collect(),
        (0..frames)
            .map(|i| 0.10 * (w * i as f32 + 0.3).sin())
            .collect(),
    ]
}

fn render(
    plugin: &Plugin,
    [l, r]: [&[f32]; 2],
    changes: &[clap_event_param_value],
) -> [Vec<f32>; 2] {
    let (mut left, mut right) = (vec![0.0; l.len()], vec![0.0; r.len()]);
    plugin.render([l, r], [&mut left, &mut right], changes);
    [left, right]
}

#[test]
fn descriptor_ports_and_parameter_text_are_exposed() {
    let plugin = Plugin::new();
    unsafe {
        let desc = &*(*plugin.raw).desc;
        assert_eq!(CStr::from_ptr(desc.id), PLUGIN_ID);
        assert_eq!(CStr::from_ptr(desc.name), c"BleepLoop Amp");
        assert_eq!(CStr::from_ptr(desc.vendor), c"BleepLoop");
        assert_eq!(CStr::from_ptr(desc.version), c"0.1.0");
        let features = slice::from_raw_parts(desc.features, 4);
        assert_eq!(CStr::from_ptr(features[0]), c"audio-effect");
        assert_eq!(CStr::from_ptr(features[1]), c"stereo");
        assert_eq!(CStr::from_ptr(features[2]), c"distortion");
        assert!(features[3].is_null());
        for id in [c"clap.gui", c"clap.timer-support", c"clap.posix-fd-support"] {
            assert_eq!(!plugin.extension(id).is_null(), cfg!(target_os = "linux"));
        }

        let ports = &*plugin
            .extension(CLAP_EXT_AUDIO_PORTS)
            .cast::<clap_plugin_audio_ports>();
        for (input, id, pair) in [(true, 0, 1), (false, 1, 0)] {
            assert_eq!(ports.count.unwrap()(plugin.raw, input), 1);
            let mut port = MaybeUninit::<clap_audio_port_info>::uninit();
            assert!(ports.get.unwrap()(plugin.raw, 0, input, port.as_mut_ptr()));
            let port = port.assume_init();
            assert_eq!(
                (port.id, port.in_place_pair, port.channel_count),
                (id, pair, 2)
            );
            assert_eq!(port.flags, CLAP_AUDIO_PORT_IS_MAIN);
            assert_eq!(CStr::from_ptr(port.port_type), CLAP_PORT_STEREO);
        }

        let params = plugin.params();
        assert_eq!(params.count.unwrap()(plugin.raw), COUNT as u32);
        let names = [
            c"Gain",
            c"Bass",
            c"Mid",
            c"Treble",
            c"Level",
            c"Cab",
            c"OD",
            c"OD Drive",
            c"OD Tone",
            c"OD Level",
            c"Gate",
            c"Input",
            c"Amp",
            c"Delay",
            c"Delay Time",
            c"Delay Feedback",
            c"Delay Mix",
            c"Reverb",
            c"Reverb Size",
            c"Reverb Mix",
        ];
        let knob = (0.0, 10.0);
        let switch = (0.0, 1.0);
        let bounds = [
            knob,
            knob,
            knob,
            knob,
            (-24.0, 12.0),
            switch,
            switch,
            knob,
            knob,
            knob,
            knob,
            (-12.0, 24.0),
            (0.0, 3.0),
            switch,
            (60.0, 1200.0),
            knob,
            knob,
            switch,
            knob,
            knob,
        ];
        for (index, (name, bounds)) in names.into_iter().zip(bounds).enumerate() {
            let mut info = MaybeUninit::<clap_param_info>::uninit();
            assert!(params.get_info.unwrap()(
                plugin.raw,
                index as u32,
                info.as_mut_ptr()
            ));
            let info = info.assume_init();
            assert_eq!(CStr::from_ptr(info.name.as_ptr()), name);
            assert_eq!(info.id, index as u32 + 1);
            assert_eq!((info.min_value, info.max_value), bounds);
            assert_eq!(info.default_value, DEFAULTS[index]);
            assert_ne!(info.flags & CLAP_PARAM_IS_AUTOMATABLE, 0);
            assert_eq!(
                info.flags & CLAP_PARAM_IS_STEPPED != 0,
                [5, 6, 12, 13, 17].contains(&index)
            );
            assert_eq!(info.flags & CLAP_PARAM_IS_ENUM != 0, index == VOICE);
        }
        assert_eq!(plugin.values(), DEFAULTS);
        for (id, value, expected) in [
            (1, 5.0, c"5.0"),
            (5, -3.0, c"-3.0 dB"),
            (6, 1.0, c"On"),
            (6, 0.0, c"Off"),
            (7, 1.0, c"On"),
            (11, 2.5, c"2.5"),
            (12, 18.0, c"18.0 dB"),
            (13, 0.0, c"Classic"),
            (13, 1.0, c"Clean"),
            (13, 2.0, c"Crunch"),
            (13, 3.0, c"Lead"),
            (15, 380.0, c"380 ms"),
        ] {
            let mut text = [0 as c_char; 16];
            assert!(params.value_to_text.unwrap()(
                plugin.raw,
                id,
                value,
                text.as_mut_ptr(),
                text.len() as u32
            ));
            assert_eq!(CStr::from_ptr(text.as_ptr()), expected);
            let mut parsed = f64::NAN;
            assert!(params.text_to_value.unwrap()(
                plugin.raw,
                id,
                expected.as_ptr(),
                &mut parsed
            ));
            assert_eq!(parsed, value);
        }
        // The amp by name in any case, or by number.
        for (text, value) in [
            (c"crunch", 2.0),
            (c"LEAD", 3.0),
            (c" 1 ", 1.0),
            (c"2.4", 2.0),
        ] {
            let mut parsed = f64::NAN;
            assert!(params.text_to_value.unwrap()(
                plugin.raw,
                13,
                text.as_ptr(),
                &mut parsed
            ));
            assert_eq!(parsed, value, "{text:?}");
        }
        let mut parsed = f64::NAN;
        assert!(!params.text_to_value.unwrap()(
            plugin.raw,
            13,
            c"Vox".as_ptr(),
            &mut parsed
        ));
    }
}

#[test]
fn rates_block_sizes_and_latency_match_the_amp() {
    for rate in [RATE, 44_100] {
        for size in [1, 127, 128, MAX_BLOCK] {
            let plugin = Plugin::running(rate);
            let mut amp = fresh_amp(rate);
            let latency = unsafe {
                &*plugin
                    .extension(CLAP_EXT_LATENCY)
                    .cast::<clap_plugin_latency>()
            };
            assert_eq!(unsafe { latency.get.unwrap()(plugin.raw) }, amp.latency());

            // A fresh one-frame call is silent during the amp's startup latency. Keep calling
            // with the same block size until the guitar signal has passed through.
            let frames = MAX_BLOCK.div_ceil(size) * size;
            let [l, r] = sine(rate, frames);
            let (mut out_l, mut out_r) = (vec![0.0; frames], vec![0.0; frames]);
            for i in (0..frames).step_by(size) {
                let range = i..i + size;
                plugin.render(
                    [&l[range.clone()], &r[range.clone()]],
                    [&mut out_l[range.clone()], &mut out_r[range]],
                    &[],
                );
            }
            let (mut want_l, mut want_r) = (vec![0.0; frames], vec![0.0; frames]);
            amp.process([&l, &r], [&mut want_l, &mut want_r]);
            assert!(out_l.iter().chain(&out_r).all(|sample| sample.is_finite()));
            assert!(out_l.iter().any(|sample| sample.abs() > 0.001));
            assert_eq!(out_l, want_l, "{rate} Hz, {size} frames");
            assert_eq!(out_r, want_r, "{rate} Hz, {size} frames");
        }
    }
}

#[test]
fn gain_automation_starts_at_the_event_frame() {
    let plugin = Plugin::running(RATE);
    let [l, r] = sine(RATE, 2048);
    let input = [&l[..], &r[..]];
    let at = 511;
    let unautomated = render(&plugin, input, &[]);
    plugin.reset();
    let automated = render(&plugin, input, &[event(at as u32, 1, 10.0)]);

    let mut amp = fresh_amp(RATE);
    let (mut want_l, mut want_r) = (vec![0.0; l.len()], vec![0.0; l.len()]);
    amp.process([&l[..at], &r[..at]], [&mut want_l[..at], &mut want_r[..at]]);
    amp.set_params(&AmpParams {
        gain: 10.0,
        ..plugin_defaults()
    });
    amp.process([&l[at..], &r[at..]], [&mut want_l[at..], &mut want_r[at..]]);
    assert_eq!(&automated[0][..at], &unautomated[0][..at]);
    assert_ne!(&automated[0][at..], &unautomated[0][at..]);
    assert_eq!(automated, [want_l, want_r]);
    assert_eq!(plugin.value(1), 10.0);
}

#[test]
fn events_at_or_after_block_end_apply_at_block_end() {
    let frames = 1024;
    let [l, r] = sine(RATE, frames);
    let input = [&l[..], &r[..]];
    let unautomated = render(&Plugin::running(RATE), input, &[]);
    for time in [frames as u32, u32::MAX] {
        let plugin = Plugin::running(RATE);
        let output = render(&plugin, input, &[event(time, 1, 10.0)]);
        assert_eq!(plugin.value(1), 10.0, "event at frame {time}");
        assert_eq!(output, unautomated, "event at frame {time}");
    }
}

#[test]
fn fractional_cab_value_rounds_to_the_nearest_switch_position() {
    let plugin = Plugin::new();
    for (plain, expected) in [(0.9999, 1.0), (0.4999, 0.0), (0.5, 1.0)] {
        plugin.flush(&[event(0, 6, plain)]);
        assert_eq!(plugin.value(6), expected, "Cab at {plain}");
    }
}

#[test]
fn stereo_in_place_and_mono_paths_match_separate_buffers() {
    let plugin = Plugin::running(RATE);
    let [l, r] = sine(RATE, 1024);
    let changes = [event(127, 5, -6.0)];
    let want = render(&plugin, [&l, &r], &changes);
    let plugin = Plugin::running(RATE);
    let [mut in_l, mut in_r] = [l.clone(), r.clone()];
    let pointers = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
    plugin.render_raw(l.len(), pointers, pointers, &changes);
    assert_eq!([in_l, in_r], want);

    let plugin = Plugin::running(RATE);
    let mono = render(&plugin, [&l, &l], &[]);
    plugin.reset();
    let mut mono_in = l.clone();
    let mono_ptr = mono_in.as_mut_ptr();
    let mut right = vec![0.0; l.len()];
    plugin.render_raw(l.len(), [mono_ptr], [mono_ptr, right.as_mut_ptr()], &[]);
    assert_eq!([mono_in, right], mono);

    plugin.reset();
    let mut output = vec![0.0; l.len()];
    plugin.render_raw(l.len(), [l.as_ptr().cast_mut()], [output.as_mut_ptr()], &[]);
    assert_eq!(output, mono[0]);
}

#[test]
fn missing_input_port_renders_the_same_tail_as_silent_input() {
    const FRAMES: usize = 256;
    let plugin = Plugin::running(RATE);
    let [mut l, mut r] = sine(RATE, FRAMES);
    render(&plugin, [&l, &r], &[]);
    let silence = [0.0; FRAMES];
    let want = render(&plugin, [&silence; 2], &[]);
    assert!(want[0].iter().any(|sample| sample.abs() > 0.001));

    plugin.reset();
    // Prime the input scratch with nonzero samples via the in-place path.
    let in_place = [l.as_mut_ptr(), r.as_mut_ptr()];
    plugin.render_raw(FRAMES, in_place, in_place, &[]);
    let [mut left, mut right] = [vec![42.0; FRAMES], vec![42.0; FRAMES]];
    let mut output_channels = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = port(&mut output_channels);
    let absent_input = clap_process {
        audio_inputs_count: 0,
        ..block(ptr::null(), &mut output, FRAMES, ptr::null())
    };
    assert_eq!(plugin.call_process(&absent_input), CLAP_PROCESS_CONTINUE);
    assert_eq!([left, right], want);
}

#[test]
fn activation_refuses_blocks_above_the_limit() {
    let plugin = Plugin::new();
    let limit = 1 << 20;
    for (max, expected) in [(limit + 1, false), (limit, true)] {
        unsafe {
            let raw = &*plugin.raw;
            let activated = raw.activate.unwrap()(plugin.raw, RATE.into(), 1, max);
            if activated {
                raw.deactivate.unwrap()(plugin.raw);
            }
            assert_eq!(activated, expected, "activation with max_frames = {max}");
        }
    }
}

#[test]
fn rejects_missing_buffers_before_mutating_output_or_params() {
    let plugin = Plugin::running(RATE);
    // Back the oversized call with full buffers and separate stereo output.
    let mut input = [0.0; MAX_BLOCK + 1];
    let mut output = [[42.0; MAX_BLOCK + 1]; 2];
    let mut input_channels = [input.as_mut_ptr()];
    let input_port = port(&mut input_channels);
    let mut output_channels = output.each_mut().map(|ch| ch.as_mut_ptr());
    let mut output_port = port(&mut output_channels);
    let changes = [event(0, 1, 9.0)];
    let change_slice = changes.as_slice();
    let events = event_list(&change_slice);
    let valid = block(&input_port, &mut output_port, 4, &events);
    let mut missing_channel = [input.as_mut_ptr(), ptr::null_mut()];
    let missing = port(&mut missing_channel);
    let missing_data = clap_audio_buffer {
        data32: ptr::null_mut(),
        ..input_port
    };
    let mut missing_output_channels = [ptr::null_mut()];
    let mut missing_output = port(&mut missing_output_channels);
    for malformed in [
        clap_process {
            audio_outputs_count: 0,
            ..valid
        },
        clap_process {
            audio_inputs: ptr::null(),
            ..valid
        },
        clap_process {
            audio_outputs: ptr::null_mut(),
            ..valid
        },
        clap_process {
            audio_inputs: &missing,
            ..valid
        },
        clap_process {
            audio_inputs: &missing_data,
            ..valid
        },
        clap_process {
            audio_outputs: &mut missing_output,
            ..valid
        },
        clap_process {
            frames_count: MAX_BLOCK as u32 + 1,
            ..valid
        },
    ] {
        assert_eq!(plugin.call_process(&malformed), CLAP_PROCESS_ERROR);
    }
    assert_eq!(output, [[42.0; MAX_BLOCK + 1]; 2]);
    assert_eq!(plugin.values(), DEFAULTS);
    assert_eq!(plugin.call_process(&valid), CLAP_PROCESS_CONTINUE);
    assert!(output.iter().all(|ch| ch[..4] != [42.0; 4]));
    assert_eq!(plugin.value(1), 9.0);
}

unsafe extern "C" fn write_state(
    stream: *const clap_ostream,
    data: *const c_void,
    size: u64,
) -> i64 {
    let out = unsafe { &mut *(*stream).ctx.cast::<Vec<u8>>() };
    let bytes = unsafe { slice::from_raw_parts(data.cast::<u8>(), size.min(3) as usize) };
    out.extend_from_slice(bytes);
    bytes.len() as i64
}

unsafe extern "C" fn read_state(stream: *const clap_istream, out: *mut c_void, size: u64) -> i64 {
    let remaining = unsafe { &mut *(*stream).ctx.cast::<&[u8]>() };
    let n = remaining.len().min(size.min(3) as usize);
    unsafe { ptr::copy_nonoverlapping(remaining.as_ptr(), out.cast::<u8>(), n) };
    *remaining = &remaining[n..];
    n as i64
}

fn load_state(plugin: &Plugin, mut bytes: &[u8]) -> bool {
    let stream = clap_istream {
        ctx: ptr::from_mut(&mut bytes).cast(),
        read: Some(read_state),
    };
    unsafe { plugin.state().load.unwrap()(plugin.raw, &stream) }
}

fn save_state(plugin: &Plugin) -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();
    let stream = clap_ostream {
        ctx: ptr::from_mut(&mut bytes).cast(),
        write: Some(write_state),
    };
    assert!(unsafe { plugin.state().save.unwrap()(plugin.raw, &stream) });
    bytes
}

fn set_all(plugin: &Plugin, values: [f64; COUNT]) {
    let changes: [_; COUNT] = std::array::from_fn(|i| event(0, i as u32 + 1, values[i]));
    plugin.flush(&changes);
    assert_eq!(plugin.values(), values);
}

const CHANGED: [f64; COUNT] = [
    9.5, 1.25, 3.0, 8.5, -3.0, 0.0, 1.0, 7.0, 2.0, 6.5, 1.5, 12.0, // the amp
    2.0,  // Crunch
    1.0, 60.0, 5.0, 6.0, 1.0, 7.0, 4.0, // delay and reverb
];

#[test]
fn state_round_trips_clamps_and_refuses_bad_input() {
    let original = Plugin::new();
    let values = CHANGED;
    set_all(&original, values);
    let mut bytes = save_state(&original);
    assert_eq!(&bytes[..8], b"LFAP\x03\0\0\0");
    assert_eq!(bytes.len(), 8 + COUNT * 8);

    let mut recalled = Plugin::new();
    assert!(load_state(&recalled, &bytes));
    assert_eq!(recalled.values(), values);

    let mut bad_magic = bytes.clone();
    bad_magic[0] ^= 1;
    let mut bad_version = bytes.clone();
    bad_version[4] = 4;
    let mut nonfinite = bytes.clone();
    nonfinite[96..104].copy_from_slice(&f64::NAN.to_le_bytes());
    for corrupt in [
        &bad_magic[..],
        &bad_version,
        &nonfinite,
        &bytes[..bytes.len() - 1],
    ] {
        assert!(!load_state(&recalled, corrupt));
        assert_eq!(recalled.values(), values);
    }

    recalled.start(RATE);
    let [l, r] = sine(RATE, 1024);
    let before = render(&recalled, [&l, &r], &[]);
    let out_of_range: [f64; COUNT] = [
        20.0, -1.0, 50.0, -2.0, -30.0, 2.0, 0.6, 11.0, -1.0, 99.0, -3.0, 40.0, 9.0, 0.6, 5000.0,
        11.0, -1.0, 0.4, 20.0, -5.0,
    ];
    for (dst, value) in bytes[8..].chunks_exact_mut(8).zip(out_of_range) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    assert!(load_state(&recalled, &bytes));
    assert_eq!(
        recalled.values(),
        [
            10.0, 0.0, 10.0, 0.0, -24.0, 1.0, 1.0, 10.0, 0.0, 10.0, 0.0, 24.0, 3.0, 1.0, 1200.0,
            10.0, 0.0, 0.0, 10.0, 0.0
        ]
    );
    recalled.reset();
    assert_ne!(render(&recalled, [&l, &r], &[]), before);
}

/// A sound saved before the voices and the ambience plays as it did: the Classic amp, dry.
#[test]
fn version_1_and_2_states_load_as_the_classic_amp_without_delay_or_reverb() {
    for (version, stored) in [(1, 6), (2, 12)] {
        let mut bytes = b"LFAP\0\0\0\0".to_vec();
        bytes[4] = version;
        for value in &CHANGED[..stored] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let plugin = Plugin::new();
        set_all(&plugin, CHANGED);
        assert!(load_state(&plugin, &bytes));
        let mut want = DEFAULTS;
        want[..stored].copy_from_slice(&CHANGED[..stored]);
        want[VOICE] = 0.0;
        assert_eq!(plugin.values(), want, "version {version}");
        assert!(!load_state(&plugin, &bytes[..bytes.len() - 1]));
    }
}

#[test]
fn the_pedal_gate_input_voice_and_ambience_parameters_reach_the_amp() {
    let plugin = Plugin::running(RATE);
    // Long enough for the reverb's first reflections.
    let [l, r] = sine(RATE, MAX_BLOCK);
    let changes: [_; 14] = std::array::from_fn(|i| event(0, i as u32 + 7, CHANGED[i + 6]));
    let got = render(&plugin, [&l, &r], &changes);
    assert_ne!(got[0], got[1], "the ambience is stereo");

    let mut amp = fresh_amp(RATE);
    amp.set_params(&AmpParams {
        drive_on: true,
        drive: 7.0,
        tone: 2.0,
        od_level: 6.5,
        gate: 1.5,
        input_db: 12.0,
        voice: AmpVoice::Crunch,
        ambience: AmbienceParams {
            delay_on: true,
            delay_ms: 60.0,
            delay_feedback: 5.0,
            delay_mix: 6.0,
            reverb_on: true,
            reverb_size: 7.0,
            reverb_mix: 4.0,
        },
        ..plugin_defaults()
    });
    let (mut want_l, mut want_r) = (vec![0.0; l.len()], vec![0.0; l.len()]);
    amp.process([&l, &r], [&mut want_l, &mut want_r]);
    assert_eq!(got, [want_l, want_r]);
    plugin.reset();
    assert_ne!(
        render(&plugin, [&l, &r], &[]),
        render(&Plugin::running(RATE), [&l, &r], &[])
    );
}
