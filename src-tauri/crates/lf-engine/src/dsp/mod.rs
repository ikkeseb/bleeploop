//! Stage 3: the synths, the FX and the limiter, ported literally from what Tone.js 15.1.22 builds on
//! Blink's Web Audio nodes (Chromium 153). Each port is tested against the Tone reference renders in
//! `tests/fixtures/tone`, captured from Tone 15.1.22 (Tone has left the repo; git history keeps the
//! generator, the removed `verify/probes/tone-refs.mjs`, last at 167430ba), and holds the tightest
//! tolerance class it passes, recorded in its test (the classes and the harness: `tests/common/refs.rs`).
//! The engine plays them through [`crate::effects`] and [`crate::instruments`], and the limiter on its
//! master bus. The Blink ports are BSD-3 (`THIRD-PARTY-NOTICES.md`).
//!
//! Every scenario passes class N but the reverb bus's (class S). Bit-exact: the limiter (a literal port
//! of Blink's DynamicsCompressorKernel) and the reverb IR. Near exact, the residual a change is
//! compared against: the lead, piano, organ and pad −125 to −141 dB (Blink's band-limited PeriodicWave
//! tables), the bass −114 dB, the drum kit −95 dB (the metals' FM near Nyquist, Blink's biquad
//! tail-stop). The feedback delay departs from Tone on purpose and has no reference: Tone feeds its
//! echoes back a quantum late, this one on the frame they are read (`fx::delay`, whose property test
//! pins where each echo lands and how it decays). A bypassed delay still leaks its echoes into every
//! chain at −56 dB, so the FX references match only up to that delay's second echo: there the filter,
//! the stutter, the bypass crossfade and the reverb bus (Blink's partitioned convolver on RustFFT
//! 6.4.1, the FFT Chromium runs, where RustFFT picks its AVX code as it did for the reference) are
//! bit-exact. Over the whole render the leak is the residual: the filter and stutter −60 to −64 dB, the
//! pitch shift near −62 dB (its own, under the leak, −69 to −72 dB: a 1-ulp wave-table difference moves
//! its float delay reads), and the reverb bus −59 dB, a hair over class N's −60 dB bar. FFT paths may
//! take ≤ −120 dB instead of bit-exact. Two literal Tone behaviours stay: a bypassed chain is not bit-transparent
//! (about +0.035 dB), and a closed stutter gate leaks about 0.2 % of the dry signal.
//!
//! Costs per 128-frame quantum at 48 kHz, release, on the dev PC: the pad at 12 voices 85 µs, the drum
//! kit with all 16 voices ringing 367 µs, a chain with pitch on 18 µs, the reverb bus 47 µs mean and
//! 106 µs worst (the whole engine's bars: `tests/perf.rs`).
//!
//! - Building blocks, one of each: param automation ([`param`], with Blink's time and quantum helpers),
//!   [`gain`], Tone's signal plumbing and `Scale` ([`signal`]), buffer playback and noise ([`buffer_source`],
//!   [`noise`]), [`oscillator`], [`envelope`], the delay line ([`delay`]), [`biquad`] and Tone's
//!   [`filter`], [`crossfade`], Blink's ConvolverNode ([`convolver`]), fdlibm ([`fdlibm`]), the seeded
//!   `Math.random` ([`rng`]) and the soft ceiling the OTT and the final output share ([`ceiling`]).
//! - Instruments and effects: the lead, piano, organ and pad synths with the app's poly layer and
//!   modulation, the bass and the drum kit ([`synth`]); the per-track FX chain with its filter, pitch shift,
//!   stutter and feedback delay, and the shared reverb bus ([`fx`]); the reverb IR ([`reverb_ir`]); the
//!   master limiter ([`compressor`]).
//! - The guitar amp ([`amp`]) models a preamp, tone stack, power stage and switchable 4×12 cabinet,
//!   behind an input trim, a noise gate and an overdrive pedal (`drive.rs`).
//!   Its Clean, Crunch and Lead voices run neural captures (`amp_voice.rs`, through `nam-rs`) from
//!   local files that are not part of the repository; a build without them plays Classic for those;
//!   [`ambience`] is the delay and reverb that follow it.
//! - The input OTT ([`ott`]): a three-band upward and downward compressor on a fitted model of Xfer's
//!   OTT, one instance on each plugin slot's output and one on the built-in instruments' sum (its
//!   properties: `tests/ott.rs`; the model held against an independent port: `examples/ott_compare.rs`).
//!
//! The crate briefing (`lib.rs`) lists what is not built yet.

pub mod ambience;
pub mod amp;
mod amp_voice;
pub mod biquad;
pub mod buffer_source;
pub mod ceiling;
pub mod compressor;
pub mod convolver;
pub mod crossfade;
pub mod delay;
mod drive;
pub mod envelope;
pub mod fdlibm;
pub mod filter;
pub mod fx;
pub mod gain;
pub mod noise;
pub mod oscillator;
pub mod ott;
pub mod param;
pub mod reverb_ir;
pub mod rng;
pub mod signal;
pub mod synth;
