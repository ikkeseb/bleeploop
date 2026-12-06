//! OWNS: each lane's FX chain and the shared reverb bus they send to, the grid the chains' rhythmic
//! effects follow, and what CLEAR and COPY do to a lane's FX. Ported from `fx/fx.ts` and the
//! FX side of `looper/{playback,machine}.ts`.
//!
//! A lane plays through its chain (lane volume first, as the web's gain feeds the chain); the chain's
//! output goes to the master bus and its reverb send into the one [`ReverbBus`], whose stereo output
//! goes to the master bus too. Every chain and the bus are built in [`LaneFx::new`] and render every
//! block, so a delay or reverb tail rings on after its lane stops, as the web's chains do once built. A
//! lane that FADEs (the engine's own, no web counterpart) takes its returns down with it: its delay feeds
//! its echoes back under the fade's ramp ([`LaneFx::render`]).
//!
//! The DSP runs on its own clock: the device frame less every frame the device skipped (an xrun that
//! jumps the frame counter), so its blocks always follow each other, as Blink's do. Methods take device
//! frames; [`LaneFx::set_offset`] keeps the difference.
//!
//! The chains take the looper's beat grid (its origin and the tempo's beat) whenever it moves, where the
//! web handed the loop's anchor to a chain as its lane started: the grid moves only while no lane plays
//! (a first take, an import, an idle restart), so every playing lane has the grid it would have had. A
//! multiply re-anchors the loop, not the beat grid (`Looper::grid_origin`): a stutter's dotted gate keeps
//! its phase across it. (A device gap moves the origin on the DSP clock while lanes play; the re-timed
//! grid keeps the device-frame phase.) CLEAR resets the lane's FX to the
//! defaults, COPY gives the copy the source's FX (`machine.ts` `clear`, `copy`), and a load each loaded
//! lane its session's ([`LaneFx::set_state`]). CLEAR and a load also silence the lane's chain history
//! at their frame (the delay line and its feedback, the filter's memory, the PitchShift's lines;
//! [`LaneFx::clear_history`], no web counterpart): a CLEAR cuts its loop's echoes there as it cuts the
//! loop, and nothing from before either comes back through a delay turned on later. A parameter is clamped
//! to its def's range; a change sounds from the next quantum boundary, as a live Web Audio param does.
//!
//! A lane is stereo, so its chain runs once per channel: two instances under one set of controls (every
//! setting, state, bypass, grid and history change reaches both on the same frame), and a lane with equal
//! sides plays through each exactly what the mono chain played. The reverb send is the mean of the two
//! channels' sends (for equal sides, the send itself, bit for bit).
//!
//! Each lane's pan ([`pan_gains`], the engine's own) is a balance on the chain's direct output: its
//! left gain on the left channel, its right gain on the right, so a lane with equal sides is placed
//! exactly as the mono lane was; the reverb send is taken before it and stays unpanned. A `SetPan` glides the position frame by
//! frame (`crate::glide`, over [`PAN_TAU_SECONDS`]) and each frame plays at the gains of the position it
//! has reached, so a move lands on the same frame at any block size; a settled position plays at gains
//! computed once, and the centre adds the direct output as it did before pan, bit for bit. Construction,
//! CLEAR (centre), COPY (the source's target) and a load (its track's) set the position where they put
//! the target: no glide from the old one.

use std::f64::consts::{FRAC_PI_4, SQRT_2};
use std::sync::{Arc, Mutex, PoisonError};

use crate::api::TRACK_COUNT;
use crate::dsp::buffer_source::AudioBuffer;
use crate::dsp::fx::{default_fx_states, Ctl, FxChain, FxKind, FxParam, FxParamDef, FxState, FxTiming, ReverbBus, REVERB_DECAY, REVERB_PRE_DELAY};
use crate::dsp::noise;
use crate::dsp::param::QUANTUM;
use crate::dsp::reverb_ir;
use crate::engine::NOISE_SEED;
use crate::grid::{frames_per_bar, Frame, Meter};

/// `value` within `def`'s range, an integer param rounded half up first.
fn clamped(def: &FxParamDef, value: f64) -> f64 {
    let value = if def.integer { (value + 0.5).floor() } else { value };
    value.clamp(def.min, def.max)
}

/// The reverb IR's two draws (`makeReverbBus`'s `Math.random` calls). Fixed, so a render repeats.
const IR_DRAWS: [f64; 2] = [0.25, 0.75];

/// A pan move's time constant: a lane's volume's (`looper`).
pub const PAN_TAU_SECONDS: f64 = 0.01;

/// The pan law: the left and right gains at pan `p` (-1 hard left, 0 centre, 1 hard right), constant
/// power normalised to the centre: `L = sqrt(2) cos(t)`, `R = sqrt(2) sin(t)`, `t = (p + 1) pi / 4`. The
/// centre is exactly `[1, 1]` (a lane plays there as it did before pan) and a hard pan exactly
/// `[sqrt(2), 0]` or `[0, sqrt(2)]`: +3 dB on one side, silence on the other. `L^2 + R^2 = 2` throughout.
/// A pan outside -1..1 is taken at the nearer end.
pub fn pan_gains(p: f64) -> [f64; 2] {
    if p == 0.0 {
        [1.0, 1.0]
    } else if p >= 1.0 {
        [0.0, SQRT_2]
    } else if p <= -1.0 {
        [SQRT_2, 0.0]
    } else {
        let t = (p + 1.0) * FRAC_PI_4;
        [SQRT_2 * t.cos(), SQRT_2 * t.sin()]
    }
}

/// A lane's pan as a `SetPan` value lands: clamped to -1..1 (-0 as 0); a value that is no number, the
/// centre.
fn pan_target(p: f32) -> f32 {
    if p.is_finite() { p.clamp(-1.0, 1.0) + 0.0 } else { 0.0 }
}

/// One lane's pan: its target, the position a glide has reached, and the gains there once it rests.
#[derive(Clone, Copy, Debug)]
struct Pan {
    target: f32,
    at: f64,
    /// `pan_gains(at)` while `at` rests on `target`; computed when it lands there.
    gains: [f64; 2],
}

impl Pan {
    /// Resting on `target`, with no glide from where it was.
    fn seeded(target: f32) -> Pan {
        let target = pan_target(target);
        Pan { target, at: target as f64, gains: pan_gains(target as f64) }
    }
}

pub struct LaneFx {
    sample_rate: u32,
    /// Two per lane, left then right (lane `i`'s at `2 i` and `2 i + 1`), on the heap (a chain is
    /// ~80 kB of render buffers).
    chains: Vec<FxChain>,
    bus: ReverbBus,
    /// Device frames the DSP clock is behind.
    offset: Frame,
    /// The grid the chains hold: its origin on the DSP clock and its quarter note's period (as bits). The
    /// origin re-anchors a stutter's phase; the period changes with the tempo or the meter.
    timing: Option<(Frame, u64)>,
    pans: [Pan; TRACK_COUNT],
    pan_coef: f64,
    /// Per lane, its chain's output over the chunk [`LaneFx::render`] last rendered: `[min, max]`,
    /// spanning zero; what the engine folds into the scope's columns ([`crate::scope`]). Written only
    /// while the taps are on ([`LaneFx::set_env`]), so a closed stage view renders exactly what it
    /// rendered before the taps existed.
    env: [[f32; 2]; TRACK_COUNT],
    env_on: bool,
    out: [[f32; QUANTUM]; 2],
    send: [[f32; QUANTUM]; 2],
    sends: [f32; QUANTUM],
    wet: [[f32; QUANTUM]; 2],
}

/// The bus reverb's IR, from `white`, Tone's white noise table (the one the drum kit plays too:
/// `Instruments::new`). Allocates: `Engine::new` takes it from [`shared_reverb_ir`], for this bus and
/// the input sends' reverb (`input_fx`).
pub fn reverb_ir(sample_rate: u32, white: &Arc<AudioBuffer>) -> [Vec<f32>; 2] {
    reverb_ir::generate(white, sample_rate as f32, REVERB_DECAY, REVERB_PRE_DELAY, IR_DRAWS)
}

/// [`reverb_ir()`] over the engine's white noise ([`noise::shared`]): made once per process for each rate,
/// then shared (it never changes). The first call for a rate allocates: call off the audio thread.
pub fn shared_reverb_ir(sample_rate: u32) -> Arc<[Vec<f32>; 2]> {
    type Ir = Arc<[Vec<f32>; 2]>;
    static IRS: Mutex<Vec<(u32, Ir)>> = Mutex::new(Vec::new());
    let mut irs = IRS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, ir)) = irs.iter().find(|(rate, _)| *rate == sample_rate) {
        return Arc::clone(ir);
    }
    let [white, _] = noise::shared(NOISE_SEED, sample_rate);
    let ir = Arc::new(reverb_ir(sample_rate, &white));
    irs.push((sample_rate, Arc::clone(&ir)));
    ir
}

impl LaneFx {
    /// Allocates (the chains and the bus's convolver over `ir`, [`reverb_ir`]): build it off the audio
    /// thread.
    pub fn new(sample_rate: u32, ir: [&[f32]; 2]) -> Self {
        let sr = sample_rate as f32;
        let start = Ctl::at(0, sr);
        LaneFx {
            sample_rate,
            chains: (0..2 * TRACK_COUNT).map(|_| FxChain::new(sr, None, start)).collect(),
            bus: ReverbBus::new(sr, ir, 0),
            offset: 0,
            timing: None,
            pans: [Pan::seeded(0.0); TRACK_COUNT],
            pan_coef: (-1.0 / (PAN_TAU_SECONDS * sample_rate as f64)).exp(),
            env: [[0.0; 2]; TRACK_COUNT],
            env_on: false,
            out: [[0.0; QUANTUM]; 2],
            send: [[0.0; QUANTUM]; 2],
            sends: [0.0; QUANTUM],
            wet: [[0.0; QUANTUM]; 2],
        }
    }

    pub fn set_offset(&mut self, offset: Frame) {
        self.offset = offset;
    }

    fn dsp(&self, frame: Frame) -> u64 {
        (frame - self.offset) as u64
    }

    fn ctl(&self, frame: Frame) -> Ctl {
        Ctl::at(self.dsp(frame), self.sample_rate as f32)
    }

    /// Lane `lane`'s chain, its left instance (the right one holds the same controls).
    pub fn chain(&self, lane: usize) -> &FxChain {
        &self.chains[2 * lane]
    }

    /// Lane `lane`'s two instances, left then right.
    fn pair(&mut self, lane: usize) -> &mut [FxChain] {
        &mut self.chains[2 * lane..2 * lane + 2]
    }

    /// Clamped to the param's range; an integer param (semitones, a division index) rounds half up, as
    /// the UI's `Math.round` does, so a mix read back (`Looper::mix`) is one session.json's schema accepts.
    pub fn set_param(&mut self, lane: usize, param: FxParam, value: f64, frame: Frame) {
        if value.is_finite() {
            let ctl = self.ctl(frame);
            for chain in self.pair(lane) {
                chain.set_param(param, clamped(param.def(), value), ctl);
            }
        }
    }

    /// A load: lane `lane` takes `states` whole, each param as [`LaneFx::set_param`] takes it (one that
    /// is no number keeps the chain's). Ramped as a CLEAR's and a COPY's are (`FxChain::set_state`).
    pub fn set_state(&mut self, lane: usize, states: &[FxState; 5], frame: Frame) {
        let mut states = *states;
        let current = self.chains[2 * lane].get_state();
        for kind in FxKind::ALL {
            let (state, now) = (&mut states[kind.index()], &current[kind.index()]);
            for ((v, def), &old) in state.params.iter_mut().zip(kind.params()).zip(&now.params) {
                *v = if v.is_finite() { clamped(def, *v) } else { old };
            }
        }
        let ctl = self.ctl(frame);
        for chain in self.pair(lane) {
            chain.set_state(&states, ctl);
        }
    }

    pub fn set_bypass(&mut self, lane: usize, kind: FxKind, bypassed: bool, frame: Frame) {
        let ctl = self.ctl(frame);
        for chain in self.pair(lane) {
            chain.set_bypass(kind, bypassed, ctl);
        }
    }

    /// CLEAR: the lane's FX back to the defaults, its chain's history silenced ([`LaneFx::clear_history`]),
    /// its pan centred at once.
    pub fn reset(&mut self, lane: usize, frame: Frame) {
        let ctl = self.ctl(frame);
        for chain in self.pair(lane) {
            chain.set_state(&default_fx_states(), ctl);
        }
        self.clear_history(lane, frame);
        self.pans[lane] = Pan::seeded(0.0);
    }

    /// Lane `lane`'s pan target (`Command::SetPan`): what its mix reports, not where a glide has got to.
    pub fn pan(&self, lane: usize) -> f32 {
        self.pans[lane].target
    }

    /// Each lane's min and max over the chunk [`LaneFx::render`] last rendered, after its FX and its
    /// fade and before its pan: what the scope folds into its columns ([`crate::scope`]). Stale while
    /// the taps are off.
    pub fn envelope(&self) -> &[[f32; 2]; TRACK_COUNT] {
        &self.env
    }

    /// `Command::SetScope`: take each lane's envelope every render, or stop taking it.
    pub(crate) fn set_env(&mut self, on: bool) {
        self.env_on = on;
    }

    /// Where lane `lane`'s pan has got to on its glide toward [`LaneFx::pan`].
    pub fn pan_position(&self, lane: usize) -> f64 {
        self.pans[lane].at
    }

    /// `SetPan`: lane `lane`'s pan glides from where it is to `pan` (clamped; no number centres it).
    pub fn set_pan(&mut self, lane: usize, pan: f32) {
        let p = &mut self.pans[lane];
        p.target = pan_target(pan);
        if p.at == p.target as f64 {
            p.gains = pan_gains(p.at);
        }
    }

    /// A load: lane `lane`'s pan is `pan` from this frame, with no glide.
    pub fn seed_pan(&mut self, lane: usize, pan: f32) {
        self.pans[lane] = Pan::seeded(pan);
    }

    /// From `frame` on, lane `lane`'s chain holds nothing of what it heard before (`FxChain::clear_history`):
    /// the erased loop's echoes never come back through a delay turned on or a feedback raised later.
    pub fn clear_history(&mut self, lane: usize, frame: Frame) {
        let f = self.dsp(frame);
        for chain in self.pair(lane) {
            chain.clear_history(f);
        }
    }

    /// COPY: lane `to` takes lane `from`'s FX, and its pan target at once (no glide).
    pub fn copy(&mut self, from: usize, to: usize, frame: Frame) {
        let (state, ctl) = (self.chains[2 * from].get_state(), self.ctl(frame));
        for chain in self.pair(to) {
            chain.set_state(&state, ctl);
        }
        self.pans[to] = Pan::seeded(self.pans[from].target);
    }

    /// WIDE COPY, after [`LaneFx::copy`]: lane `to` takes the mirror of lane `from`'s pan target at once;
    /// a `from` within 0.1 of the centre glides to half left and `to` sits half right.
    pub fn widen(&mut self, from: usize, to: usize) {
        let pan = self.pans[from].target;
        if pan.abs() < 0.1 {
            self.set_pan(from, -0.5);
            self.pans[to] = Pan::seeded(0.5);
        } else {
            self.pans[to] = Pan::seeded(-pan);
        }
    }

    /// Hand every chain the looper's beat grid if it moved: its origin at `origin` (a device frame), a
    /// beat the quarter note of a bar of `meter` at `bpm` (the delay divisions are note values). No grid
    /// (`master` 0) leaves the last one.
    pub fn follow_grid(&mut self, origin: Frame, master: Frame, bpm: u32, meter: Meter, frame: Frame) {
        if master == 0 {
            return;
        }
        let anchor = origin - self.offset;
        let sr = self.sample_rate as f64;
        let beat_period = frames_per_bar(bpm as f64, self.sample_rate, meter) as f64 / sr / meter.quarters_per_bar();
        if self.timing == Some((anchor, beat_period.to_bits())) {
            return;
        }
        self.timing = Some((anchor, beat_period.to_bits()));
        let timing = FxTiming { anchor: anchor as f64 / sr, beat_period };
        let ctl = self.ctl(frame);
        for chain in self.chains.iter_mut() {
            chain.set_timing(timing, ctl).expect("the looper's grid is finite with a positive beat");
        }
    }

    /// Render frames `frame..frame + n`, inside one quantum: lane `i`'s signal is the pair `lanes[i]`;
    /// the chains' outputs, each at its pan's gains, and the bus's are added to `left`/`right`. A lane
    /// `fading` (FADE) has its ramp in `fades[i]`: its signal is already ramped, and its delay feeds its
    /// echoes back under the ramp too, so the echoes it held before the fade die with it instead of
    /// ringing on past the bar line at their old level (`FxChain::process_fading`). The shared reverb bus
    /// is fed the fading send, unpanned; a lane that does not fade is untouched.
    pub fn render(&mut self, frame: Frame, lanes: &[[[f32; QUANTUM]; 2]; TRACK_COUNT], fading: [bool; TRACK_COUNT], fades: &[[f32; QUANTUM]; TRACK_COUNT], left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let f = self.dsp(frame);
        debug_assert!(n <= QUANTUM && (f % QUANTUM as u64) as usize + n <= QUANTUM, "a render crosses a quantum");
        let sends = &mut self.sends[..n];
        sends.fill(0.0);
        let mut any_send = false;
        for (i, (pair, lane)) in self.chains.chunks_exact_mut(2).zip(lanes).enumerate() {
            let [out_l, out_r] = &mut self.out;
            let [send_l, send_r] = &mut self.send;
            let (out_l, out_r, send_l, send_r) = (&mut out_l[..n], &mut out_r[..n], &mut send_l[..n], &mut send_r[..n]);
            let fade = fading[i].then(|| &fades[i][..n]);
            pair[0].process_fading(f, &lane[0][..n], fade, out_l, send_l);
            pair[1].process_fading(f, &lane[1][..n], fade, out_r, send_r);
            if self.env_on {
                // The lane as the player hears it before the master: after its FX and its fade, before
                // its pan, both sides folded (`env`, for the scope's columns). `out` is read once more
                // here, so the fold rides the cache lines the chains just wrote.
                let mut env = [0.0f32; 2];
                for (&a, &b) in out_l.iter().zip(out_r.iter()) {
                    env[0] = env[0].min(a.min(b));
                    env[1] = env[1].max(a.max(b));
                }
                self.env[i] = env;
            }
            any_send |= !pair[0].send_silent() || !pair[1].send_silent();
            // The mean of the two sends: equal sides send exactly the one send (`x + x` and the half
            // are exact).
            for (s, (&a, &b)) in sends.iter_mut().zip(send_l.iter().zip(send_r.iter())) {
                *s += crate::fold(a, b);
            }
            let pan = &mut self.pans[i];
            let target = pan.target as f64;
            let frames = left.iter_mut().zip(right.iter_mut()).zip(out_l.iter().zip(out_r.iter()));
            if pan.at == target && pan.gains == [1.0, 1.0] {
                for ((l, r), (&a, &b)) in frames {
                    *l += a;
                    *r += b;
                }
            } else if pan.at == target {
                let [gl, gr] = pan.gains;
                for ((l, r), (&a, &b)) in frames {
                    *l += (gl * a as f64) as f32;
                    *r += (gr * b as f64) as f32;
                }
            } else {
                for ((l, r), (&a, &b)) in frames {
                    let [gl, gr] = pan_gains(pan.at);
                    *l += (gl * a as f64) as f32;
                    *r += (gr * b as f64) as f32;
                    pan.at = crate::glide(pan.at, target, self.pan_coef);
                }
                if pan.at == target {
                    pan.gains = pan_gains(target);
                }
            }
        }
        let [wl, wr] = &mut self.wet;
        let (wl, wr) = (&mut wl[..n], &mut wr[..n]);
        self.bus.process(f, any_send.then_some(&*sends), wl, wr);
        for ((l, r), (&a, &b)) in left.iter_mut().zip(right.iter_mut()).zip(wl.iter().zip(wr.iter())) {
            *l += a;
            *r += b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`LaneFx::render`] as it was before pan (`ff03884a`) and before stereo lanes, every lane unfaded:
    /// each mono chain's output (each lane's left instance) added to both sides, then the bus's.
    fn render_before_pan(fx: &mut LaneFx, frame: Frame, lanes: &[[f32; QUANTUM]; TRACK_COUNT], left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let f = fx.dsp(frame);
        let LaneFx { chains, bus, out, send, sends, wet, .. } = fx;
        let sends = &mut sends[..n];
        sends.fill(0.0);
        let mut any_send = false;
        for (chain, lane) in chains.iter_mut().step_by(2).zip(lanes) {
            let (out, send) = (&mut out[0][..n], &mut send[0][..n]);
            chain.process_fading(f, &lane[..n], None, out, send);
            any_send |= !chain.send_silent();
            for (s, &x) in sends.iter_mut().zip(send.iter()) {
                *s += x;
            }
            for ((l, r), &x) in left.iter_mut().zip(right.iter_mut()).zip(out.iter()) {
                *l += x;
                *r += x;
            }
        }
        let [wl, wr] = wet;
        let (wl, wr) = (&mut wl[..n], &mut wr[..n]);
        bus.process(f, any_send.then_some(&*sends), wl, wr);
        for ((l, r), (&a, &b)) in left.iter_mut().zip(right.iter_mut()).zip(wl.iter().zip(wr.iter())) {
            *l += a;
            *r += b;
        }
    }

    /// Two copies of the same five busy lanes (every effect but the stutter on, the reverb bus fed): one
    /// rendered by [`LaneFx::render`] with both sides of each lane equal, the other by the mono render
    /// before pan, `edit(fx, frame)` applied to
    /// both before each quantum (the reference ignores what it does to pans). Per quantum: whether the bits
    /// matched, and where the rendered copy's pans had got to after it.
    fn against_before_pan(mut edit: impl FnMut(&mut LaneFx, Frame)) -> Vec<(bool, [f64; TRACK_COUNT])> {
        const SR: u32 = 48_000;
        let ir: Vec<f32> = (0..9_600).map(|k| ((k * 7_919 % 1_000) as f32 / 1_000.0 - 0.5) * (-(k as f32) / 2_000.0).exp()).collect();
        let build = || {
            let mut fx = LaneFx::new(SR, [&ir, &ir]);
            for lane in 0..TRACK_COUNT {
                for kind in [FxKind::Filter, FxKind::Pitch, FxKind::Delay, FxKind::Reverb] {
                    fx.set_bypass(lane, kind, false, 0);
                }
                fx.set_param(lane, FxParam::Semitones, lane as f64 - 2.0, 0);
                fx.set_param(lane, FxParam::Feedback, 0.6, 0);
                fx.set_param(lane, FxParam::Amount, 0.5, 0);
            }
            fx
        };
        let (mut panned, mut before) = (build(), build());
        let mut lanes = [[0.0f32; QUANTUM]; TRACK_COUNT];
        let fading = [false; TRACK_COUNT];
        let fades = [[0.0f32; QUANTUM]; TRACK_COUNT];
        let (mut a, mut b) = ([[0.0f32; QUANTUM]; 2], [[0.0f32; QUANTUM]; 2]);
        (0..375)
            .map(|q| {
                let frame = (q * QUANTUM) as Frame;
                for (i, lane) in lanes.iter_mut().enumerate() {
                    for (k, x) in lane.iter_mut().enumerate() {
                        *x = ((((frame as usize + k) * (31 + 6 * i)) % 197) as f32 / 98.5 - 1.0) * 0.4;
                    }
                }
                edit(&mut panned, frame);
                edit(&mut before, frame);
                for side in a.iter_mut().chain(b.iter_mut()) {
                    side.fill(0.0);
                }
                let [al, ar] = &mut a;
                let pairs: [[[f32; QUANTUM]; 2]; TRACK_COUNT] = lanes.map(|lane| [lane, lane]);
                panned.render(frame, &pairs, fading, &fades, al, ar);
                let [bl, br] = &mut b;
                render_before_pan(&mut before, frame, &lanes, bl, br);
                let bits = |x: &[[f32; QUANTUM]; 2]| x.iter().flatten().map(|v| v.to_bits()).collect::<Vec<_>>();
                (bits(&a) == bits(&b), std::array::from_fn(|i| panned.pan_position(i)))
            })
            .collect()
    }

    /// The quanta in `from..` whose bits did not match.
    fn differing(quanta: &[(bool, [f64; TRACK_COUNT])], from: usize) -> Vec<usize> {
        (from..quanta.len()).filter(|&q| !quanta[q].0).collect()
    }

    #[test]
    fn a_centred_lane_plays_the_bits_it_played_before_pan() {
        let fresh = against_before_pan(|_, _| {});
        assert_eq!(differing(&fresh, 0), [0usize; 0], "a fresh engine's centred lanes");
        // A pan that moves away and comes back: once it rests on the centre again, the same bits.
        let moved = against_before_pan(|fx, frame| match frame {
            0 => fx.set_pan(1, 0.7),
            12_800 => fx.set_pan(1, 0.0),
            _ => {}
        });
        let panned = (1..100).filter(|&q| !moved[q].0).count();
        assert!(panned > 90, "while panned, the bits differ ({panned} of 99 quanta)");
        let back = moved.iter().position(|(_, at)| at[1] == 0.0).expect("the pan came back to the centre");
        assert!(back > 100, "it glided back ({back})");
        assert_eq!(differing(&moved, back + 1), [0usize; 0], "back on the centre: the bits of before pan");
        // A centre reached with no glide (a COPY of a centred lane over a panned one, a CLEAR): the same.
        let seeded = against_before_pan(|fx, frame| match frame {
            0 => fx.seed_pan(2, -1.0),
            6_400 => fx.copy(0, 2, frame),
            12_800 => fx.seed_pan(3, 0.4),
            19_200 => fx.reset(3, frame),
            _ => {}
        });
        // Some early quanta match (8 to 17 when this was written): lane 2's direct output is silent there.
        assert!((0..50).filter(|&q| !seeded[q].0).count() > 30, "lane 2 panned hard left");
        assert_eq!(differing(&seeded, 50).into_iter().filter(|&q| !(100..150).contains(&q)).collect::<Vec<_>>(), [0usize; 0], "a COPY's and a CLEAR's centre");
    }
}
