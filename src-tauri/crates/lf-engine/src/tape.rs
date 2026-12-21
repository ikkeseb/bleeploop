//! The record tap shared by KEEP and the late REC snap. Cuts invalidate history for
//! new presses. Jobs already reading it use rendered positions, immune to device jumps.

use crate::api::Pair;
use crate::grid::Frame;
use crate::hits::{Hits, Phrase};
use crate::looper::job_frames;

pub(crate) struct Tape {
    buf: Vec<Pair>,
    cursor: Frame,
    from: Frame,
    end: Frame,
    align: Frame,
    hop: Frame,
    energy: f64,
    loud: Vec<u64>,
    hits: Hits,
}

impl Tape {
    pub fn new(rate: u32, capacity: Frame) -> Self {
        // Preserve a full-length take for a 20 s reach, including the late
        // landing grace (at most 375 ms) and the time to finish the copy.
        let len = (capacity + 21 * rate as Frame + job_frames(capacity) + 1) as usize;
        let hop = ((rate as Frame + 125) / 250).max(1);
        let mut buf = Vec::with_capacity(len);
        buf.resize(len, [0.0; 2]);
        let words = len / (64 * hop as usize) + 2;
        let mut loud = Vec::with_capacity(words);
        loud.resize(words, 0);
        Self { buf, cursor: 0, from: Frame::MIN, end: Frame::MIN, align: 0, hop, energy: 0.0, loud, hits: Hits::new(rate) }
    }

    pub fn cut(&mut self, at: Frame) {
        if self.from < self.end {
            self.hits.cut();
        }
        self.from = self.from.max(at);
        self.energy = 0.0;
    }

    pub fn push(&mut self, f0: Frame, input: &[Pair], align: Frame) {
        if self.end != f0 || self.align != align {
            self.cut(f0);
            self.align = align;
        }
        let mut src = input;
        while !src.is_empty() {
            let at = self.cursor as usize % self.buf.len();
            let k = src.len().min(self.buf.len() - at);
            self.buf[at..at + k].copy_from_slice(&src[..k]);
            self.cursor += k as Frame;
            src = &src[k..];
        }
        self.end = f0 + input.len() as Frame;
        let mut f = self.from.max(f0);
        if f < self.end {
            self.hits.push(f, &input[(f - f0) as usize..]);
        }
        while f < self.end {
            let hop = (f - self.from) / self.hop;
            let next = self.from + (hop + 1) * self.hop;
            let to = next.min(self.end);
            for &[l, r] in &input[(f - f0) as usize..(to - f0) as usize] {
                self.energy += l as f64 * l as f64 + r as f64 * r as f64;
            }
            if to == next {
                let word = hop as usize / 64 % self.loud.len();
                let bit = 1 << (hop % 64);
                self.loud[word] &= !bit;
                if self.energy > 2.0 * (0.001_f32 as f64).powi(2) * self.hop as f64 {
                    self.loud[word] |= bit;
                }
                self.energy = 0.0;
            }
            f = to;
        }
    }

    pub fn oldest(&self) -> Frame {
        self.from.max(self.end.saturating_sub(self.buf.len() as Frame))
    }

    pub fn holds(&self, lo: Frame, hi: Frame, align: Frame) -> bool {
        self.align == align && self.end == hi && self.oldest() <= lo
    }

    pub fn position(&self, f: Frame) -> Frame {
        self.cursor + (f - self.end)
    }

    pub fn copy(&self, mut pos: Frame, mut out: &mut [Pair]) {
        while !out.is_empty() {
            let at = pos.rem_euclid(self.buf.len() as Frame) as usize;
            let n = out.len().min(self.buf.len() - at);
            let (head, rest) = out.split_at_mut(n);
            head.copy_from_slice(&self.buf[at..at + n]);
            pos += n as Frame;
            out = rest;
        }
    }

    pub fn read(&self, src: Frame, missing: Frame, punch: Frame, offset: Frame, out: &mut [Pair]) {
        let pad = (missing - offset).clamp(0, out.len() as Frame) as usize;
        out[..pad].fill([0.0; 2]);
        let at = offset + pad as Frame;
        self.copy(src + at, &mut out[pad..]);
        if missing > 0 && at < missing + punch {
            for (d, x) in (at - missing..punch).zip(&mut out[pad..]) {
                *x = x.map(|y| y * (d as f32 / punch as f32));
            }
        }
    }

    pub fn sample(&self, pos: Frame) -> Pair {
        self.buf[pos.rem_euclid(self.buf.len() as Frame) as usize]
    }

    // The absolute silence gate still protects the seam and the captured span.
    fn active(&self, lo: Frame, hi: Frame) -> bool {
        let a = (lo - self.from + self.hop - 1) / self.hop;
        let b = (hi - self.from) / self.hop;
        (a / 64..(b + 63) / 64).rev().any(|w| {
            let mut bits = self.loud[w as usize % self.loud.len()];
            bits &= !0 << (a - w * 64).max(0);
            bits &= !0 >> (w * 64 + 64 - b).max(0);
            bits != 0
        })
    }

    pub fn cut_since(&self, pos: Frame) -> bool {
        self.position(self.from) > pos
    }

    pub fn quiet_before(&self, pos: Frame) -> bool {
        let end = self.end - (self.cursor - pos);
        let lo = end - 2 * self.hop;
        lo >= self.oldest() && !self.active(lo, end)
    }

    pub fn free_start(&self, now: Frame, align: Frame) -> Option<Frame> {
        // Look back to the last cut even if the opening has rolled off the
        // tape. A lost opening invalidates the take, never shortens it.
        let first = self.hits.live_first(self.from, now)?;
        self.holds(first, now, align).then_some(first)
    }

    pub fn phrase(&self) -> Option<Phrase> {
        // The opening sets the bar phase even after its audio rolls off.
        // If the hit ring also wraps, only its oldest remaining hit can lead.
        // A slow swell without an attack can still follow the moving grid.
        self.hits.phrase(self.from).or_else(|| self.hits.audible().then_some(Phrase { first: self.from, last: self.from, ringing_from: None }))
    }

    pub fn window(&self, start: Frame, end: Frame, now: Frame, align: Frame, beat: Frame) -> Option<Frame> {
        // Pad a fresh cut, never an overwritten part of a played phrase.
        let lo = start.max(self.from);
        let hi = end.min(now);
        (self.holds(lo, now, align) && hi - lo >= beat && self.active(lo, hi)).then_some(lo - start)
    }
}
