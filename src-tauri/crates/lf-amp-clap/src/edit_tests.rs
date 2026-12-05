//! The editor's edits as the host receives them, through the plugin's `params.flush` and `process`,
//! with no X server: the tests make the calls the editor makes.

use std::ffi::c_void;
use std::ptr;

use clap_sys::events::{
    clap_event_header, clap_event_param_gesture, clap_event_param_value, clap_output_events,
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END,
    CLAP_EVENT_PARAM_VALUE,
};

use crate::gui::link::CAPACITY;
use crate::gui::view::Edit;
use crate::params::*;
use crate::*;

#[derive(Debug, PartialEq, Clone, Copy)]
enum Seen {
    Begin(u32),
    Value(u32, f64),
    End(u32),
}

/// A host's output list that takes at most `room` events.
struct Out {
    seen: Vec<Seen>,
    room: usize,
}

impl Out {
    fn new(room: usize) -> Self {
        Self {
            seen: Vec::new(),
            room,
        }
    }

    fn list(&mut self) -> clap_output_events {
        clap_output_events {
            ctx: ptr::from_mut(self).cast::<c_void>(),
            try_push: Some(try_push),
        }
    }
}

unsafe extern "C" fn try_push(
    list: *const clap_output_events,
    event: *const clap_event_header,
) -> bool {
    let out = unsafe { &mut *(*list).ctx.cast::<Out>() };
    if out.room == 0 {
        return false;
    }
    out.room -= 1;
    let header = unsafe { &*event };
    assert_eq!(header.space_id, CLAP_CORE_EVENT_SPACE_ID);
    out.seen.push(match header.type_ {
        CLAP_EVENT_PARAM_VALUE => {
            let e = unsafe { &*event.cast::<clap_event_param_value>() };
            assert_eq!(
                (e.note_id, e.port_index, e.channel, e.key),
                (-1, -1, -1, -1)
            );
            Seen::Value(e.param_id, e.value)
        }
        type_ => {
            let id = unsafe { &*event.cast::<clap_event_param_gesture>() }.param_id;
            match type_ {
                CLAP_EVENT_PARAM_GESTURE_BEGIN => Seen::Begin(id),
                CLAP_EVENT_PARAM_GESTURE_END => Seen::End(id),
                other => panic!("event type {other}"),
            }
        }
    });
    true
}

static HOST: clap_host = clap_host {
    clap_version: CLAP_VERSION,
    host_data: ptr::null_mut(),
    name: c"Edit test host".as_ptr(),
    vendor: c"".as_ptr(),
    url: c"".as_ptr(),
    version: c"".as_ptr(),
    get_extension: None,
    request_restart: None,
    request_process: None,
    request_callback: None,
};

struct Plugin(*const clap_plugin);

impl Plugin {
    fn new() -> Self {
        let raw = unsafe { factory_create(&FACTORY, &HOST, PLUGIN_ID.as_ptr()) };
        assert!(!raw.is_null());
        Self(raw)
    }

    fn instance(&self) -> &Instance {
        unsafe { Instance::get(self.0) }.unwrap()
    }

    /// What the editor does for one edit.
    fn edit(&self, edit: Edit) {
        if let Edit::Set(index, value) = edit {
            self.instance().set(index, value);
        }
        unsafe { self.instance().link.send(edit) };
    }

    fn flush(&self, room: usize) -> Vec<Seen> {
        let mut out = Out::new(room);
        let list = out.list();
        unsafe { params_flush(self.0, ptr::null(), &list) };
        out.seen
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe { destroy(self.0) };
    }
}

/// Follow the gestures: one begins once and ends once, per parameter.
fn follow(seen: &[Seen], open: &mut Vec<u32>) {
    for &event in seen {
        match event {
            Seen::Begin(id) => {
                assert!(!open.contains(&id), "{id} began twice");
                open.push(id);
            }
            Seen::End(id) => {
                assert!(open.contains(&id), "{id} ended without a begin");
                open.retain(|&o| o != id);
            }
            Seen::Value(..) => {}
        }
    }
}

fn last_value(seen: &[Seen], wanted: u32) -> Option<f64> {
    seen.iter().rev().find_map(|&event| match event {
        Seen::Value(id, value) if id == wanted => Some(value),
        _ => None,
    })
}

const ID: u32 = OD_DRIVE as u32 + 1;

#[test]
fn a_gesture_reaches_the_output_events_of_flush_and_of_process() {
    let plugin = Plugin::new();
    plugin.edit(Edit::Begin(OD_DRIVE));
    plugin.edit(Edit::Set(OD_DRIVE, 7.5));
    assert!(plugin.flush(0).is_empty(), "a full list takes nothing");
    assert_eq!(
        plugin.flush(64),
        [Seen::Begin(ID), Seen::Value(ID, 7.5)],
        "what the list refused comes with the next call, still open"
    );

    plugin.edit(Edit::Set(OD_DRIVE, 8.0));
    plugin.edit(Edit::End(OD_DRIVE));
    let mut samples = [[0.25f32; 64]; 2];
    let mut channels = samples.each_mut().map(|ch| ch.as_mut_ptr());
    let mut port = clap_audio_buffer {
        data32: channels.as_mut_ptr(),
        data64: ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let port = ptr::from_mut(&mut port);
    let mut out = Out::new(64);
    let list = out.list();
    let block = clap_process {
        steady_time: -1,
        frames_count: 64,
        transport: ptr::null(),
        audio_inputs: port,
        audio_outputs: port,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: ptr::null(),
        out_events: &list,
    };
    unsafe {
        assert!(activate(plugin.0, 48_000.0, 1, 64));
        assert_eq!(process(plugin.0, &block), CLAP_PROCESS_CONTINUE);
        deactivate(plugin.0);
    }
    assert_eq!(out.seen, [Seen::Value(ID, 8.0), Seen::End(ID)]);
    let [input, output] = plugin.instance().link.take_peaks();
    assert_eq!(input, 0.25);
    let rendered = samples.iter().flatten().fold(0.0f32, |p, s| p.max(s.abs()));
    assert_eq!(output, rendered);
    assert_eq!(plugin.instance().link.take_peaks(), [0.0; 2]);
}

#[test]
fn a_run_of_values_reaches_the_host_as_its_newest() {
    let plugin = Plugin::new();
    plugin.edit(Edit::Begin(OD_DRIVE));
    for value in [1.0, 2.0, 3.0] {
        plugin.edit(Edit::Set(OD_DRIVE, value));
    }
    plugin.edit(Edit::End(OD_DRIVE));
    assert_eq!(
        plugin.flush(64),
        [Seen::Begin(ID), Seen::Value(ID, 3.0), Seen::End(ID)]
    );
}

#[test]
fn a_host_value_does_not_move_a_held_knob() {
    let plugin = Plugin::new();
    plugin.edit(Edit::Begin(GAIN));
    plugin.edit(Edit::Set(GAIN, 9.0));
    assert!(!plugin.instance().host_set(GAIN, 1.0));
    assert!(
        plugin.instance().host_set(BASS, 1.0),
        "another knob is free"
    );
    assert_eq!(plugin.instance().values()[GAIN], 9.0);
    plugin.edit(Edit::End(GAIN));
    assert!(plugin.instance().host_set(GAIN, 1.0));
    assert_eq!(plugin.instance().values()[GAIN], 1.0);
}

#[test]
fn overflow_leaves_no_gesture_open_and_sends_the_final_value() {
    let plugin = Plugin::new();
    let mut open = Vec::new();
    // The ring fills inside the drag: the end and the last values are what does not fit.
    plugin.edit(Edit::Begin(OD_DRIVE));
    for step in 0..3 * CAPACITY {
        plugin.edit(Edit::Set(OD_DRIVE, step as f64 / (3 * CAPACITY) as f64));
    }
    plugin.edit(Edit::Set(OD_DRIVE, 6.5));
    plugin.edit(Edit::End(OD_DRIVE));
    // A whole gesture that never fits at all.
    plugin.edit(Edit::Begin(OD));
    plugin.edit(Edit::Set(OD, 1.0));
    plugin.edit(Edit::End(OD));
    let seen = plugin.flush(usize::MAX);
    follow(&seen, &mut open);
    assert!(open.is_empty(), "{open:?} left open");
    assert_eq!(last_value(&seen, ID), Some(6.5));
    assert_eq!(last_value(&seen, OD as u32 + 1), Some(1.0));
    assert!(plugin.flush(usize::MAX).is_empty());

    // Still held when it is drained: it stays open until the player lets go.
    plugin.edit(Edit::Begin(OD_DRIVE));
    for _ in 0..2 * CAPACITY {
        plugin.edit(Edit::Set(OD_DRIVE, 2.5));
    }
    follow(&plugin.flush(usize::MAX), &mut open);
    assert_eq!(open, [ID]);
    plugin.edit(Edit::End(OD_DRIVE));
    follow(&plugin.flush(usize::MAX), &mut open);
    assert!(open.is_empty());
}

#[test]
fn a_list_that_fills_part_way_is_repaired_on_later_calls() {
    for room in 1..6 {
        let plugin = Plugin::new();
        for (index, value) in [(OD_DRIVE, 7.0), (OD_TONE, 3.0)] {
            plugin.edit(Edit::Begin(index));
            plugin.edit(Edit::Set(index, value));
            plugin.edit(Edit::End(index));
        }
        let mut open = Vec::new();
        let mut seen = Vec::new();
        for _ in 0..12 {
            let next = plugin.flush(room);
            follow(&next, &mut open);
            seen.extend(next);
        }
        assert!(open.is_empty(), "room {room}: {open:?} left open");
        assert_eq!(last_value(&seen, ID), Some(7.0), "room {room}");
        assert_eq!(
            last_value(&seen, OD_TONE as u32 + 1),
            Some(3.0),
            "room {room}"
        );
    }
}
