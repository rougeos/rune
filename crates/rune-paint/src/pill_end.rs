//! A pill's smoothed end (`El::pill_end`), carried in a continuous corner's signed radius.
//!
//! A continuous corner's radius is negative. A pill's smoothed end is a negative `f32` whose
//! exponent is exactly 2^30, which no real radius reaches; its mantissa holds the end's run along
//! the long side (1 to 4 times `m`, half the shorter side; 11 bits) and the exponent with which
//! it leaves the long edges (2 to 8; 12 bits). The shaders' `sd_pill_end` (`clip.wgsl`) and
//! [`sd_pill_end`] draw each quarter of the end as `|x / (run m)|^n + |y / m|^2 = 1`: the tip is
//! round, and the curvature falls to zero where the end meets the long edges. A uniform clip
//! keeps the radius whole ([`crate::pack_clip_radii`]); code that only knows continuous corners
//! reads it as a plain continuous pill (its magnitude is clamped to `m`).

#![forbid(unsafe_code)]

/// The sign and exponent bits of a tagged pill end.
pub const PILL_END_TAG: u32 = 0xce80_0000;
/// The bits [`PILL_END_TAG`] fixes.
pub const PILL_END_MASK: u32 = 0xff80_0000;

const RUN_STEPS: f32 = 2047.0;
const EXPONENT_STEPS: f32 = 4095.0;

/// Whether a signed corner radius is a tagged pill end ([`PILL_END_TAG`]).
#[inline]
pub fn is_pill_end(radius: f32) -> bool {
    radius.to_bits() & PILL_END_MASK == PILL_END_TAG
}

/// The tagged radius of a pill whose ends run `run` times half its shorter side along its long
/// side (clamped to 1..=4) and leave the long edges with exponent `exponent` (clamped to 2..=8).
#[inline]
pub fn pill_end_radius(run: f32, exponent: f32) -> f32 {
    let run_q = (((run.clamp(1.0, 4.0) - 1.0) / 3.0) * RUN_STEPS).round() as u32;
    let exp_q = (((exponent.clamp(2.0, 8.0) - 2.0) / 6.0) * EXPONENT_STEPS).round() as u32;
    f32::from_bits(PILL_END_TAG | (run_q.min(2047) << 12) | exp_q.min(4095))
}

/// The run and exponent a tagged radius carries ([`pill_end_radius`]'s inverse, to its steps).
#[inline]
pub fn pill_end_shape(radius: f32) -> (f32, f32) {
    let bits = radius.to_bits();
    let run = 1.0 + ((bits >> 12) & 0x7ff) as f32 * (3.0 / RUN_STEPS);
    let n = 2.0 + (bits & 0xfff) as f32 * (6.0 / EXPONENT_STEPS);
    (run, n)
}

/// Signed distance to a box of half size `half` whose ends are the tagged pill end `radius`:
/// `clip.wgsl`'s `sd_pill_end`, for the CPU rasterizers.
pub fn sd_pill_end(p: [f32; 2], half: [f32; 2], radius: f32) -> f32 {
    let (run, n) = pill_end_shape(radius);
    let (h, ap) = if half[0] >= half[1] {
        (half, [p[0].abs(), p[1].abs()])
    } else {
        ([half[1], half[0]], [p[1].abs(), p[0].abs()])
    };
    let e = [(run * h[1]).min(h[0]), h[1]];
    let q = [h[0] - ap[0], h[1] - ap[1]];
    let v = [e[0] - q[0], e[1] - q[1]];
    if v[0] <= 0.0 || v[1] <= 0.0 || h[1] <= 0.0 {
        return (-q[0]).max(-q[1]);
    }
    let a = [v[0] / e[0], v[1] / e[1]];
    let ax = a[0].powf(n - 1.0);
    let g = [n * ax / e[0], 2.0 * a[1] / e[1]];
    (ax * a[0] + a[1] * a[1] - 1.0) / (g[0] * g[0] + g[1] * g[1]).sqrt().max(1e-6)
}

#[cfg(test)]
#[path = "pill_end_tests.rs"]
mod tests;
