//! Tunable physics of touch and trackpad scrolling: the elastic stretch past a scroll viewport's
//! ends, the return to the edge, and the momentum deceleration after a fling.
//!
//! The defaults are Rune's own (an iOS-like feel). [`ScrollPhysics::APPKIT`] is the classic macOS
//! model published in WebKit's `ScrollAnimatorMac.mm` (2011): a stretch proportional to the
//! overscrolled distance, and a return of the form `(x0 + a * v0 * t) * exp(-k * t)` that starts
//! moving at once and never overshoots the edge. The setting is process-wide and applies on every
//! platform, so a host can give its apps the same feel everywhere.

use std::sync::RwLock;

/// Scroll physics shared by touch pans, phased trackpad pans and their momentum.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ScrollPhysics {
    /// Fraction of the overscrolled distance shown while a finger drags past an edge, near the edge.
    pub rubber_coeff: f64,
    /// Asymptote (points) of the stretch for long pulls; `f64::INFINITY` makes the stretch linear.
    pub rubber_dim: f64,
    /// Rate (1/s) of the return to the edge (a critically damped spring of this angular frequency).
    pub rebound_rate: f64,
    /// Fraction of the scrolling velocity carried into the stretch when momentum crosses an edge.
    pub rebound_carry: f32,
    /// Start the return at speed `rebound_rate * stretch` instead of from rest, as AppKit does.
    pub rebound_kick: bool,
    /// Exponential momentum deceleration rate (1/s): the speed falls by `exp(-decay * t)`.
    pub momentum_decay: f32,
    /// The shape of the glide after the fingers lift.
    pub glide: Glide,
    /// A trackpad gesture that moves mostly along an axis nothing under the pointer can scroll
    /// scrolls nothing, as in AppKit (its axis is locked to the dominant one), instead of
    /// scrolling the other axis by its smaller share.
    pub cross_axis_inert: bool,
    /// With the renderer's own trackpad scrolling on (`App::trackpad_momentum(true)`), the glide
    /// after the fingers lift follows the platform's momentum events (macOS) instead of one
    /// computed from the release velocity. Where that glide reaches an end it turns into this
    /// physics' stretch and return, and the rest of the platform's momentum is ignored. A finger
    /// drag past an end stretches as without it.
    pub system_momentum: bool,
}

/// The shape of the glide after the fingers lift (a fling's momentum).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Glide {
    /// The speed falls by `exp(-momentum_decay * t)`.
    Exponential,
}

impl ScrollPhysics {
    /// Rune's own physics.
    pub const RUNE: Self = Self {
        rubber_coeff: 0.55,
        rubber_dim: 300.0,
        rebound_rate: 14.0,
        rebound_carry: 1.0,
        rebound_kick: false,
        momentum_decay: 2.002,
        glide: Glide::Exponential,
        cross_axis_inert: false,
        system_momentum: false,
    };

    /// The classic AppKit model with WebKit's published constants (`rubberbandStiffness` 20,
    /// `rubberbandAmplitude` 0.31, `rubberbandPeriod` 1.6: stretch = overscroll / 20, return rate
    /// 20 / 1.6 = 12.5 per second). Momentum decay is not part of that model; 3.6 per second
    /// matches WebKit's published estimate of a flick's travel (16.7 per-frame deltas at 60 Hz).
    pub const APPKIT: Self = Self {
        rubber_coeff: 1.0 / 20.0,
        rubber_dim: f64::INFINITY,
        rebound_rate: 12.5,
        rebound_carry: 0.31,
        rebound_kick: true,
        momentum_decay: 3.6,
        glide: Glide::Exponential,
        cross_axis_inert: true,
        system_momentum: false,
    };

    /// Whether momentum crossing an edge needs the split-frame entry (any non-Rune rebound shape).
    pub(crate) fn shaped_entry(&self) -> bool {
        self.rebound_kick || self.rebound_carry != 1.0
    }
}

impl Default for ScrollPhysics {
    fn default() -> Self {
        Self::RUNE
    }
}

static PHYSICS: RwLock<ScrollPhysics> = RwLock::new(ScrollPhysics::RUNE);

/// Sets the scroll physics for every window and runtime in the process.
pub fn set_scroll_physics(physics: ScrollPhysics) {
    *PHYSICS.write().unwrap_or_else(|e| e.into_inner()) = physics;
}

/// The scroll physics in effect.
pub fn scroll_physics() -> ScrollPhysics {
    *PHYSICS.read().unwrap_or_else(|e| e.into_inner())
}

/// The momentum deceleration rate in effect (1/s).
#[inline]
pub(crate) fn scroll_decay() -> f32 {
    scroll_physics().momentum_decay
}

/// One step of the glide in effect from speed `v` (points per second) over `dt` seconds: the
/// distance it moves and its speed after.
#[inline]
pub(crate) fn glide_step(v: f32, dt: f32) -> (f64, f32) {
    match scroll_physics().glide {
        Glide::Exponential => {
            let k = scroll_decay();
            let decay = (-k * dt).exp();
            (f64::from(v * (1.0 - decay) / k), v * decay)
        }
    }
}

/// The distance the glide in effect still covers from speed `v` until its speed falls to
/// `stop` (points per second); 0 when `v` is already at or under it.
#[inline]
pub(crate) fn glide_distance(v: f32, stop: f32) -> f64 {
    if !v.is_finite() || !stop.is_finite() || stop < 0.0 || v.abs() <= stop {
        return 0.0;
    }
    match scroll_physics().glide {
        Glide::Exponential => f64::from(v - v.signum() * stop) / f64::from(scroll_decay()),
    }
}

/// How long the glide in effect takes from speed `v` to cover `distance` points (same sign as
/// `v`), or `None` when it never gets that far.
#[inline]
pub(crate) fn glide_time_to(v: f32, distance: f64) -> Option<f32> {
    match scroll_physics().glide {
        Glide::Exponential => {
            let k = scroll_decay();
            let left = f64::from(k) * distance / f64::from(v);
            (left < 1.0).then(|| (-(1.0 - left).ln() / f64::from(k)) as f32)
        }
    }
}

/// The glide's speed `t` seconds after it was at `v`.
#[inline]
pub(crate) fn glide_speed_after(v: f32, t: f32) -> f32 {
    match scroll_physics().glide {
        Glide::Exponential => v * (-scroll_decay() * t).exp(),
    }
}
