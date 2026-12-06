//! The soft ceiling: the identity up to a knee, then a tanh curve that meets it with slope 1 and no
//! curvature and approaches a top it never reaches. A function of the sample alone (no state, no
//! lookahead, no latency), so it changes nothing about block-size identity. Two users: the input OTT's
//! wet path ([`super::ott::ceiling`]) and the engine's safety knee on the final device and Share sums
//! ([`safety_knee`]), where the unlimited monitor joins the limited bus.

/// The safety knee's knee and top, linear: the identity, bit for bit, up to −1 dBFS; never past −0.1.
pub const SAFETY_KNEE: f64 = 0.891_250_938_133_745_6; // −1 dBFS
pub const SAFETY_TOP: f64 = 0.988_553_094_656_938_9; // −0.1 dBFS

/// `x` up to `knee` in magnitude, then `knee + (top − knee) · tanh((|x| − knee) / (top − knee))` with
/// `x`'s sign. The tanh runs only above the knee.
#[inline]
pub fn soft_ceiling(x: f64, knee: f64, top: f64) -> f64 {
    let a = x.abs();
    if a <= knee {
        return x;
    }
    let room = top - knee;
    (knee + room * ((a - knee) / room).tanh()).copysign(x)
}

/// The engine's last step on each sample of the device and Share outputs: [`soft_ceiling`] at
/// [`SAFETY_KNEE`] and [`SAFETY_TOP`]. A sample at or under the knee comes back bit for bit.
#[inline]
pub fn safety_knee(x: f32) -> f32 {
    soft_ceiling(x as f64, SAFETY_KNEE, SAFETY_TOP) as f32
}
