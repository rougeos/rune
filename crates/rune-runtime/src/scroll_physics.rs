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
    /// With [`RubberLength::Viewport`] it is used only for a viewport with no length.
    pub rubber_dim: f64,
    /// What the stretch's asymptote is: `rubber_dim`, or the viewport's own length on that axis.
    pub rubber_length: RubberLength,
    /// Rate (1/s) of the return to the edge (a critically damped spring of this angular frequency).
    pub rebound_rate: f64,
    /// Fraction of the scrolling velocity carried into the stretch when momentum crosses an edge.
    pub rebound_carry: f32,
    /// Fraction of the fingers' speed carried into the return when they lift past an edge while
    /// moving away from the content (the return is then `(x0 + lift_carry * v0 * t) *
    /// exp(-rebound_rate * t)`). The same as `rebound_carry` in every preset but
    /// [`Self::APPKIT_NATIVE`], where a native list's recorded returns set it apart.
    pub lift_carry: f32,
    /// Start the return at speed `rebound_rate * stretch` instead of from rest, as AppKit does.
    pub rebound_kick: bool,
    /// Exponential momentum deceleration rate (1/s): the speed falls by `exp(-decay * t)`
    /// ([`Glide::Exponential`]).
    pub momentum_decay: f32,
    /// The shape of the glide after the fingers lift.
    pub glide: Glide,
    /// How a trackpad pan's speed at lift is measured from its last movements.
    pub release: Release,
    /// The fastest a trackpad glide starts or reaches an end (points per second).
    pub max_glide_speed: f32,
    /// A trackpad pan whose last movement before the fingers lift (its distance over the time
    /// since the movement before, those under [`Release::Average`]'s `min_gap` apart counted
    /// together) is slower than this starts no glide (points per second; 0: any speed glides).
    /// macOS starts no momentum after a stroke that slows to a stop under the fingers, so a
    /// native list stays where the fingers left it however fast the stroke was before.
    pub min_lift_speed: f32,
    /// A trackpad gesture that moves mostly along an axis nothing under the pointer can scroll
    /// scrolls nothing, as in AppKit (its axis is locked to the dominant one), instead of
    /// scrolling the other axis by its smaller share.
    pub cross_axis_inert: bool,
    /// The glide after a trackpad lift is Rune's own on every platform, from this physics, even
    /// where the platform makes its own momentum (macOS's momentum phase): the host's choice of
    /// the platform's momentum (`set_host_trackpad_momentum`) is then not
    /// taken, and an app that sets this drops the platform's momentum events itself. Off in
    /// every preset: the host decides, as before.
    pub own_glide: bool,
    /// A flick on a scroll-snapping view keeps this physics' glide and only runs it a little
    /// longer or shorter, so that it comes to rest on the snap point, instead of being pulled
    /// there on a spring. Off in every preset.
    pub snap_on_glide: bool,
    /// Under the system's Reduce Motion, the motion a person's own trackpad or touch gesture gives
    /// runs as it does without it: the stretch past an end while the fingers pull, the glide after
    /// they lift, and the return from past an end. What the app or the runtime starts on its own
    /// (a scroll asked by code, a scroll into view, a wheel click's smooth step, a fling asked by
    /// code, a settle onto a snap point that no gesture ended at) is still cut short as before. Off
    /// in every preset: Reduce Motion stops a gesture's glide, as before.
    pub glide_under_reduced_motion: bool,
}

/// The shape of the glide after the fingers lift (a fling's momentum).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Glide {
    /// The speed falls by `exp(-momentum_decay * t)`.
    Exponential,
    /// A cubic ease-out: from speed `v0` the glide runs `v0 (1 - t / T)^3` for
    /// `T = k * v0^(1/3)` seconds (`v0` in points per second) and covers `v0 T / 4` points. The
    /// cube root of the speed falls by `1 / k` per second, so a step needs only the current
    /// speed.
    Cubic {
        /// Seconds of glide per cube root of the launch speed.
        k: f32,
    },
}

/// How a trackpad pan's speed at lift is measured.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Release {
    /// The least-squares slope of the movements in the last 60 ms.
    LeastSquares,
    /// An exponential average of each movement's speed (its distance over the time since the
    /// one before), in order.
    Average {
        /// The newest movement's share of the average.
        weight: f32,
        /// Movements closer than this (seconds) to the last one counted are not counted on their
        /// own; their distance is counted with the next one.
        min_gap: f64,
        /// A movement after a pause longer than this (seconds) starts the average over.
        reset: f64,
    },
}

/// What the stretch past an end tends to for long pulls.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum RubberLength {
    /// [`ScrollPhysics::rubber_dim`].
    Fixed,
    /// The viewport's own length on the pulled axis, so a pull stretches a short view less.
    Viewport,
}

impl ScrollPhysics {
    /// Rune's own physics.
    pub const RUNE: Self = Self {
        rubber_coeff: 0.55,
        rubber_dim: 300.0,
        rubber_length: RubberLength::Fixed,
        rebound_rate: 14.0,
        rebound_carry: 1.0,
        lift_carry: 1.0,
        rebound_kick: false,
        momentum_decay: 2.002,
        glide: Glide::Exponential,
        release: Release::LeastSquares,
        max_glide_speed: 8000.0,
        min_lift_speed: 0.0,
        cross_axis_inert: false,
        own_glide: false,
        snap_on_glide: false,
        glide_under_reduced_motion: false,
    };

    /// The classic AppKit model with WebKit's published constants (`rubberbandStiffness` 20,
    /// `rubberbandAmplitude` 0.31, `rubberbandPeriod` 1.6: stretch = overscroll / 20, return rate
    /// 20 / 1.6 = 12.5 per second). Momentum decay is not part of that model; 3.6 per second
    /// matches WebKit's published estimate of a flick's travel (16.7 per-frame deltas at 60 Hz).
    pub const APPKIT: Self = Self {
        rubber_coeff: 1.0 / 20.0,
        rubber_dim: f64::INFINITY,
        rubber_length: RubberLength::Fixed,
        rebound_rate: 12.5,
        rebound_carry: 0.31,
        lift_carry: 0.31,
        rebound_kick: true,
        momentum_decay: 3.6,
        glide: Glide::Exponential,
        release: Release::LeastSquares,
        max_glide_speed: 8000.0,
        min_lift_speed: 0.0,
        cross_axis_inert: true,
        own_glide: false,
        snap_on_glide: false,
        glide_under_reduced_motion: false,
    };

    /// How a native macOS list (`NSScrollView`) draws a trackpad flick, a pull past an end and its
    /// return: a cubic glide (`k` 0.063) launched from an average of the finger's speed (newest
    /// movement weighted 0.8, movements under 2 ms apart counted with the next, a pause over
    /// 0.2 s starting over), up to 20,000 points per second, and none when the last movement
    /// before the lift is under 100 points per second; a stretch of `c x / (1 + c x / H)`
    /// with `c` 0.075 and `H` the viewport's length; and the return of [`Self::APPKIT`], except
    /// that fingers lifting past an end carry 0.273 of their speed into it, not 0.31 (fitted on a
    /// native list's returns under a real trackpad: 37 lifts past its top at 1,100 to 20,000
    /// points per second, whole returns within a median 1.2 points). The launch is the least certain part: it follows the documented average, not a recording of
    /// the drawn glide under a real trackpad.
    pub const APPKIT_NATIVE: Self = Self {
        rubber_coeff: 0.075,
        rubber_dim: f64::INFINITY,
        rubber_length: RubberLength::Viewport,
        rebound_rate: 12.5,
        rebound_carry: 0.31,
        lift_carry: 0.273,
        rebound_kick: true,
        momentum_decay: 3.6,
        glide: Glide::Cubic { k: 0.063 },
        release: Release::Average { weight: 0.8, min_gap: 0.002, reset: 0.2 },
        max_glide_speed: 20000.0,
        min_lift_speed: 100.0,
        cross_axis_inert: true,
        own_glide: false,
        snap_on_glide: false,
        glide_under_reduced_motion: false,
    };

    /// This physics with [`Self::glide_under_reduced_motion`] set to `on`.
    pub const fn with_glide_under_reduced_motion(mut self, on: bool) -> Self {
        self.glide_under_reduced_motion = on;
        self
    }

    /// This physics with [`Self::own_glide`] set to `on`.
    pub const fn with_own_glide(mut self, on: bool) -> Self {
        self.own_glide = on;
        self
    }

    /// This physics with [`Self::snap_on_glide`] set to `on`.
    pub const fn with_snap_on_glide(mut self, on: bool) -> Self {
        self.snap_on_glide = on;
        self
    }

    /// Whether momentum crossing an edge needs the split-frame entry (any non-Rune rebound shape).
    #[doc(hidden)] pub fn shaped_entry(&self) -> bool {
        self.rebound_kick || self.rebound_carry != 1.0 || self.lift_carry != 1.0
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
#[doc(hidden)] pub fn scroll_decay() -> f32 {
    scroll_physics().momentum_decay
}

/// One step of the glide in effect from speed `v` (points per second) over `dt` seconds: the
/// distance it moves and its speed after.
#[inline]
#[doc(hidden)] pub fn glide_step(v: f32, dt: f32) -> (f64, f32) {
    match scroll_physics().glide {
        Glide::Exponential => {
            let k = scroll_decay();
            let decay = (-k * dt).exp();
            (f64::from(v * (1.0 - decay) / k), v * decay)
        }
        Glide::Cubic { k } => {
            let (k, u) = (f64::from(k), cbrt_speed(v));
            let after = (u - f64::from(dt) / k).max(0.0);
            let sign = f64::from(v.signum());
            (sign * k * (u.powi(4) - after.powi(4)) / 4.0, (sign * after.powi(3)) as f32)
        }
    }
}

/// The furthest a glide is stretched to reach a snap point, against what it would cover by
/// itself. Further, as for a slow lift that has a whole row to go, the glide would creep.
const MOST_STRETCH: f64 = 2.0;

/// [`glide_step`] for a glide at `v` that is to end `left` points further on
/// (`ScrollPhysics::snap_on_glide`): the same curve, over `left` instead of its own distance. The
/// speed after is 0 once it is there. `None` when the physics does not ask for it, or the curve
/// cannot: at rest, moving away, or with too far to go. Every step leaves the same proportion, so
/// nothing is kept between frames.
#[doc(hidden)] pub fn glide_step_onto(v: f32, left: f64, dt: f32) -> Option<(f64, f32)> {
    let physics = scroll_physics();
    if !physics.snap_on_glide || !v.is_finite() || !left.is_finite() || f64::from(v) * left <= 0.0 {
        return None;
    }
    let own = glide_distance(v, 0.0);
    if left.abs() > MOST_STRETCH * own.abs() {
        return None;
    }
    // The time runs faster or slower by the proportion of the two distances.
    let (step, after) = glide_step(v, (f64::from(dt) * own / left) as f32);
    let stretch = left / own;
    Some((step * stretch, after))
}

/// The cube root of a speed's magnitude.
#[inline]
fn cbrt_speed(v: f32) -> f64 {
    f64::from(v.abs()).cbrt()
}

/// The distance the glide in effect still covers from speed `v` until its speed falls to
/// `stop` (points per second); 0 when `v` is already at or under it.
#[inline]
#[doc(hidden)] pub fn glide_distance(v: f32, stop: f32) -> f64 {
    if !v.is_finite() || !stop.is_finite() || stop < 0.0 || v.abs() <= stop {
        return 0.0;
    }
    match scroll_physics().glide {
        Glide::Exponential => f64::from(v - v.signum() * stop) / f64::from(scroll_decay()),
        Glide::Cubic { k } => {
            let (u, s) = (cbrt_speed(v), cbrt_speed(stop));
            f64::from(v.signum()) * f64::from(k) * (u.powi(4) - s.powi(4)) / 4.0
        }
    }
}

/// How long the glide in effect takes from speed `v` to cover `distance` points (same sign as
/// `v`), or `None` when it never gets that far.
#[inline]
#[doc(hidden)] pub fn glide_time_to(v: f32, distance: f64) -> Option<f32> {
    match scroll_physics().glide {
        Glide::Exponential => {
            let k = scroll_decay();
            let left = f64::from(k) * distance / f64::from(v);
            (left < 1.0).then(|| (-(1.0 - left).ln() / f64::from(k)) as f32)
        }
        Glide::Cubic { k } => {
            let k = f64::from(k);
            let u = cbrt_speed(v);
            let d = distance * f64::from(v.signum());
            if d <= 0.0 {
                return Some(0.0);
            }
            let rest = u.powi(4) - 4.0 * d / k;
            (rest >= 0.0).then(|| (k * (u - rest.sqrt().sqrt())) as f32)
        }
    }
}

/// The glide's speed `t` seconds after it was at `v`.
#[inline]
#[doc(hidden)] pub fn glide_speed_after(v: f32, t: f32) -> f32 {
    match scroll_physics().glide {
        Glide::Exponential => v * (-scroll_decay() * t).exp(),
        Glide::Cubic { k } => {
            let after = (cbrt_speed(v) - f64::from(t) / f64::from(k)).max(0.0);
            (f64::from(v.signum()) * after.powi(3)) as f32
        }
    }
}

/// [`Release::Average`] over `samples`, `(time, cumulative travel)` oldest first: points per
/// second, or 0 when no two samples are far enough apart.
#[doc(hidden)] pub fn average_release(samples: impl Iterator<Item = (f64, f32)>, weight: f32, min_gap: f64, reset: f64) -> f64 {
    let w = f64::from(weight);
    let mut anchor: Option<(f64, f64)> = None;
    let mut avg: Option<f64> = None;
    for (t, x) in samples {
        let x = f64::from(x);
        let Some((ta, xa)) = anchor else {
            anchor = Some((t, x));
            continue;
        };
        let dt = t - ta;
        if dt < min_gap {
            continue;
        }
        let v = (x - xa) / dt;
        avg = Some(match avg {
            Some(a) if dt <= reset => w * v + (1.0 - w) * a,
            _ => v,
        });
        anchor = Some((t, x));
    }
    avg.unwrap_or(0.0)
}

/// The length the stretch past an end tends to, given the viewport's length `port` on that axis.
#[inline]
#[doc(hidden)] pub fn rubber_len(port: f64) -> f64 {
    let p = scroll_physics();
    match p.rubber_length {
        RubberLength::Viewport if port > 0.0 => port,
        _ => p.rubber_dim,
    }
}
