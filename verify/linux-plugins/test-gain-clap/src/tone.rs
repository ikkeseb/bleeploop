//! LF Test Tone's note side (cargo feature `note-source`): which keys are held, and the level that
//! follows. Host-free, so its tests need no CLAP host.
//!
//! A key is counted, not flagged: each NoteOn adds one, each NoteOff takes one off (a NoteOff for a key
//! with no count is ignored), so two NoteOns and one NoteOff still sound. Velocity and channel are
//! ignored (the key number alone is the key). A choke clears its key, a wildcard key (-1) on a NoteOff
//! or choke clears every key, and MIDI controller 123 (all notes off) or 120 (all sound off) clears every
//! key. Events apply at the start of the block they arrive in: the output is a DC level, so their
//! sample offset is not rendered.

use clap_sys::events::{clap_event_header, clap_event_midi, clap_event_note, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON};
use std::sync::atomic::{AtomicU8, Ordering};

/// The output while a key is held, before GAIN.
pub const LEVEL: f32 = 0.1;

pub struct Keys([AtomicU8; 128]);

impl Keys {
    pub const fn new() -> Keys {
        Keys([const { AtomicU8::new(0) }; 128])
    }
    pub fn note_on(&self, key: i16) {
        if let Some(count) = self.slot(key) {
            let _ = count.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_add(1)));
        }
    }
    /// A NoteOff or a choke's effect for `key`: one off its count (`all_of_it` clears it), -1 clears every key.
    pub fn note_off(&self, key: i16, all_of_it: bool) {
        if key < 0 {
            self.clear();
        } else if let Some(count) = self.slot(key) {
            let _ = count.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(if all_of_it { 0 } else { n.saturating_sub(1) }));
        }
    }
    pub fn clear(&self) {
        for count in &self.0 {
            count.store(0, Ordering::Relaxed);
        }
    }
    pub fn held(&self) -> bool {
        self.0.iter().any(|count| count.load(Ordering::Relaxed) > 0)
    }
    /// The DC level to write: `LEVEL × gain` while a key is held, exactly 0 otherwise.
    pub fn level(&self, gain: f32) -> f32 {
        if self.held() { LEVEL * gain } else { 0.0 }
    }
    fn slot(&self, key: i16) -> Option<&AtomicU8> {
        usize::try_from(key).ok().and_then(|k| self.0.get(k))
    }
    /// Applies one input event (the CLAP note events and raw MIDI); any other event is not its.
    ///
    /// # Safety
    /// `header` points to a valid event.
    pub unsafe fn apply(&self, header: *const clap_event_header) {
        unsafe {
            if (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                return;
            }
            match (*header).type_ {
                CLAP_EVENT_NOTE_ON => self.note_on((*(header as *const clap_event_note)).key),
                CLAP_EVENT_NOTE_OFF => self.note_off((*(header as *const clap_event_note)).key, false),
                CLAP_EVENT_NOTE_CHOKE => self.note_off((*(header as *const clap_event_note)).key, true),
                CLAP_EVENT_MIDI => self.midi((*(header as *const clap_event_midi)).data),
                _ => {}
            }
        }
    }
    fn midi(&self, [status, data1, data2]: [u8; 3]) {
        match status & 0xF0 {
            0x90 if data2 > 0 => self.note_on(data1 as i16),
            0x80 | 0x90 => self.note_off(data1 as i16, false),
            0xB0 if data1 == 123 || data1 == 120 => self.clear(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_key_writes_a_tenth_times_gain_and_release_is_exact_zero() {
        let keys = Keys::new();
        assert_eq!(keys.level(0.5), 0.0);
        keys.note_on(60);
        assert_eq!(keys.level(1.0), 0.1);
        assert_eq!(keys.level(0.5), 0.1 * 0.5);
        keys.note_off(60, false);
        assert_eq!(keys.level(1.0), 0.0);
    }

    #[test]
    fn double_note_on_then_one_note_off_still_sounds() {
        let keys = Keys::new();
        keys.note_on(60);
        keys.note_on(60);
        keys.note_off(60, false);
        assert!(keys.held());
        keys.note_off(60, false);
        assert!(!keys.held());
    }

    #[test]
    fn stray_note_off_is_ignored() {
        let keys = Keys::new();
        keys.note_off(60, false);
        keys.note_on(60);
        assert!(keys.held(), "the stray NoteOff must not leave a negative count");
        keys.note_off(61, false);
        assert!(keys.held(), "another key's NoteOff does not release it");
    }

    #[test]
    fn choke_and_all_notes_off_clear() {
        let keys = Keys::new();
        keys.note_on(60);
        keys.note_on(60);
        keys.note_on(64);
        keys.note_off(60, true);
        assert!(keys.held(), "key 64 is still held");
        keys.midi([0xB0, 123, 0]);
        assert!(!keys.held());
        keys.note_on(60);
        keys.note_off(-1, false);
        assert!(!keys.held());
    }

    #[test]
    fn raw_midi_notes_count_like_clap_notes() {
        let keys = Keys::new();
        keys.midi([0x90, 60, 100]);
        assert!(keys.held());
        keys.midi([0x90, 60, 0]);
        assert!(!keys.held(), "NoteOn with velocity 0 is a NoteOff");
        keys.midi([0x91, 62, 90]);
        keys.midi([0x81, 62, 0]);
        assert!(!keys.held());
    }
}
