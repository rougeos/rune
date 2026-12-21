//! Touch scrolling: a finger pans the scroll viewport under it, rubber-bands past its ends,
//! and flings it on with momentum, on every platform that reports touches (`runtime/input/touch.rs`
//! turns touches into presses, drags and these pans).
use super::*;
use crate::machine::Effects;
use crate::runtime::scroll_mode::{self as mode, Event as ModeEvent};

/// Rubber-band resistance coefficient and asymptote dimension shared by touch pans,
/// trackpad pans and anchor-shift alignment.
pub(in crate::runtime) const RUBBER_COEFF: f64 = 0.55;
pub(in crate::runtime) const RUBBER_DIM: f64 = 300.0;
/// Minimum coast velocity (logical pt/s) at which a touch-down catches a scrolling viewport
/// instead of pressing the content beneath it. Slower tail settling stays tappable so users
/// never hit dead taps as a list finishes coasting.
pub(in crate::runtime) const CATCH_MOMENTUM_VEL: f32 = 120.0;
/// Minimum distance past `[0.0, max]` (logical pt) that counts as actively overscrolled or
/// rebounding when catching a viewport on touch-down.
const CATCH_OVERSCROLL_EPS: f64 = 0.5;
/// Default in-bounds momentum coast stop threshold (logical pt/s) for programmatic flings and
/// synthesized trackpad momentum.
pub(in crate::runtime) const DEFAULT_END_COAST_VEL: f32 = 1.0;
/// Minimum in-bounds coast velocity (logical pt/s) below which touchscreen momentum scrolling
/// stops, matching iOS `UIScrollView`'s ~10 pt/s cutoff and eliminating sub-pixel tail creep.
/// Overscroll edge returns still settle flush to the edge (`< 0.1 pt` and `< 1.0 pt/s`).
pub(in crate::runtime) const TOUCH_END_COAST_VEL: f32 = 10.0;

/// Returns the in-bounds coast stop threshold (logical pt/s) for a coast initiated by touchscreen
/// (`true`) or phased trackpad (`false`).
#[inline]
pub(in crate::runtime) const fn coast_stop_vel(touch_origin: bool) -> f32 {
    if touch_origin { TOUCH_END_COAST_VEL } else { DEFAULT_END_COAST_VEL }
}

/// Whether in-bounds coast velocity `v` has reached the stop threshold for `touch_origin`.
#[inline]
pub(in crate::runtime) fn coast_vel_stopped(v: f32, touch_origin: bool) -> bool {
    if touch_origin {
        v.abs() < TOUCH_END_COAST_VEL
    } else {
        v.abs() <= DEFAULT_END_COAST_VEL
    }
}

/// A scroll viewport that was actively coasting or rebounding when a finger landed on it,
/// captured before `TouchEvent::Down` halts its motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) struct CaughtScroll {
    pub(in crate::runtime) id: NodeId,
    pub(in crate::runtime) horizontal: bool,
    /// Signed offset velocity (logical pt/s) right before halting momentum.
    pub(in crate::runtime) velocity: f32,
}

/// Result of [`RuntimeCore::touch_scroll_start`]: the vertical viewport under the finger (if
/// any) plus any viewport caught mid-coast or mid-rebound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) struct TouchScrollStart {
    pub(in crate::runtime) vertical: Option<NodeId>,
    pub(in crate::runtime) caught: Option<CaughtScroll>,
}

/// Applies the elastic rubber-band curve to raw target offset `to` against `[0.0, max]`, with
/// `ScrollPhysics::rubber_dim` as its asymptote.
#[cfg(test)]
pub(in crate::runtime) fn rubber_band(to: f64, max: f64) -> f64 {
    rubber_band_in(to, max, crate::scroll_physics::scroll_physics().rubber_dim)
}

/// Applies the elastic rubber-band curve to raw target offset `to` against `[0.0, max]`, tending
/// to `len` points for long pulls (`RuntimeCore::rubber_len`).
pub(in crate::runtime) fn rubber_band_in(to: f64, max: f64, len: f64) -> f64 {
    let p = crate::scroll_physics::scroll_physics();
    let edge = to.clamp(0.0, max);
    let over = to - edge;
    edge + over * p.rubber_coeff / (1.0 + over.abs() * p.rubber_coeff / len)
}

/// [`inv_rubber_band_in`] with `ScrollPhysics::rubber_dim` as the asymptote.
#[cfg(test)]
pub(in crate::runtime) fn inv_rubber_band(offset: f64, max: f64) -> f64 {
    inv_rubber_band_in(offset, max, crate::scroll_physics::scroll_physics().rubber_dim)
}

/// Inverse of [`rubber_band_in`], recovering the unbanded target offset from a visual offset
/// against `[0.0, max]` so catching an overscrolled viewport or shifting a virtual-list anchor
/// stays aligned with zero jump.
pub(in crate::runtime) fn inv_rubber_band_in(offset: f64, max: f64, len: f64) -> f64 {
    let edge = offset.clamp(0.0, max);
    let pulled = offset - edge;
    if pulled == 0.0 {
        return offset;
    }
    let p = crate::scroll_physics::scroll_physics();
    let abs_p = pulled.abs().min(len * 0.99);
    let over = abs_p / (p.rubber_coeff * (1.0 - abs_p / len));
    edge + pulled.signum() * over
}

/// How an active [`TouchScroll`] owns a viewport axis during a virtual-list anchor shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::runtime) enum TouchHold {
    /// No touch or phased trackpad pan owns this viewport and axis.
    None,
    /// A finger or trackpad holds or drags this viewport and axis (`Held` / `Dragging`).
    Active,
    /// The finger lifted and this viewport and axis is coasting or rebounding (`Coasting`).
    Coasting,
}

/// What a touch holds: the viewport its finger went down on, one it pans, or one it let go
/// that is still settling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) enum TouchScroll {
    /// The finger is down on this viewport, before its pan picks an axis. `origin` is the
    /// offset it holds it at.
    Held { id: NodeId, origin: f64, horizontal: bool },
    /// The finger pans this viewport from `origin`, the offset it caught it at.
    Dragging { id: NodeId, origin: f64, horizontal: bool },
    /// The finger let go; the viewport settles on its own momentum or edge return.
    /// `touch_origin` is `true` for touchscreen lifts (`TOUCH_END_COAST_VEL = 10.0 pt/s`) and
    /// `false` for synthesized phased trackpad coasts (`DEFAULT_END_COAST_VEL = 1.0 pt/s`).
    Coasting { id: NodeId, horizontal: bool, touch_origin: bool },
}

impl TouchScroll {
    /// The viewport it holds.
    pub(in crate::runtime) fn id(self) -> NodeId {
        match self {
            Self::Held { id, .. } | Self::Dragging { id, .. } | Self::Coasting { id, .. } => id,
        }
    }

    /// Whether it moves the viewport's horizontal axis (`El::scroll_x`).
    pub(in crate::runtime) fn horizontal(self) -> bool {
        match self {
            Self::Held { horizontal, .. } | Self::Dragging { horizontal, .. } | Self::Coasting { horizontal, .. } => horizontal,
        }
    }

    /// The offset the finger holds or caught the viewport at, while it has it.
    fn origin(self) -> Option<f64> {
        match self {
            Self::Held { origin, .. } | Self::Dragging { origin, .. } => Some(origin),
            Self::Coasting { .. } => None,
        }
    }

    /// Whether the finger has let go and the viewport settles on its own.
    fn coasting(self) -> bool {
        matches!(self, Self::Coasting { .. })
    }

    /// How `touch` currently owns viewport `id` on `horizontal`.
    pub(in crate::runtime) fn hold_for(touch: Option<Self>, id: NodeId, horizontal: bool) -> TouchHold {
        match touch {
            Some(Self::Held { id: tid, horizontal: th, .. } | Self::Dragging { id: tid, horizontal: th, .. })
                if tid == id && th == horizontal =>
            {
                TouchHold::Active
            }
            Some(Self::Coasting { id: tid, horizontal: th, .. }) if tid == id && th == horizontal => {
                TouchHold::Coasting
            }
            _ => TouchHold::None,
        }
    }
}

/// What happens to a touch's pan.
#[derive(Clone, Copy, Debug)]
pub(in crate::runtime) enum TouchEvent {
    /// A finger went down: `across` is the horizontal viewport under it and `vertical` the
    /// vertical one, each with its current offset.
    Down { across: Option<(NodeId, f64)>, vertical: Option<(NodeId, f64)> },
    /// The finger started panning, mostly horizontally or not.
    Pan { horizontal: bool, across: Option<(NodeId, f64)>, vertical: Option<(NodeId, f64)> },
    /// The finger lifted from `id` with `velocity` along its axis.
    Up { id: Option<NodeId>, velocity: f32, touch_origin: bool },
    /// The finger moved `d` points from the offset it caught the viewport at.
    Move { id: NodeId, d: f32 },
    /// A frame for the viewport's panned axis: its overflow bounds and the frame's time.
    Tick { id: NodeId, horizontal: bool, overflow: f64, dt: f32 },
    /// A settling viewport is still moving (`true`) or has come to rest (`false`).
    Settled { moving: bool },
    /// A virtual list shifted viewport `id`'s anchor on `horizontal` by `delta` points while
    /// a finger held or dragged it, so `origin` shifts by the same amount.
    AnchorShift { id: NodeId, horizontal: bool, delta: f64 },
}

/// What carrying out a transition does to the scroll viewports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) enum TouchEffect {
    /// Stop this viewport's momentum.
    Halt(NodeId),
    /// Stop this viewport's horizontal momentum: a touch landed across it.
    StopAcross(NodeId),
    /// Give this viewport the lifted finger's velocity along its axis.
    Fling { id: NodeId, horizontal: bool, velocity: f32, touch_origin: bool },
    /// Move this viewport `d` points from the offset the finger caught it at.
    Pan { id: NodeId, origin: f64, horizontal: bool, d: f32 },
    /// A frame while the finger holds this viewport: set its pane's bounds to `overflow`.
    Hold { id: NodeId, horizontal: bool, overflow: f64 },
    /// A frame while the viewport coasts: step its momentum and edge return by `dt`.
    Coast { id: NodeId, horizontal: bool, overflow: f64, dt: f32, touch_origin: bool },
}

/// The pan's next state, and what to do to the viewports. A finger holds the viewport it
/// went down on until its pan picks an axis, drags it from the offset it caught it at, then
/// lets it coast until it comes to rest.
pub(in crate::runtime) fn step(state: &mut Option<TouchScroll>, event: TouchEvent) -> Effects<TouchEffect> {
    match (*state, event) {
        (current, TouchEvent::Down { across, vertical }) => {
            let caught = matches!((current, across), (Some(t), Some((id, _))) if t.horizontal() && t.id() == id);
            if caught {
                *state = across.map(|(id, at)| TouchScroll::Held { id, origin: at, horizontal: true });
            } else if let Some((id, at)) = vertical {
                *state = Some(TouchScroll::Held { id, origin: at, horizontal: false });
            }
            let mut effects = Effects::none();
            if let Some((id, _)) = across {
                effects.push(TouchEffect::StopAcross(id));
            }
            if let Some((id, _)) = vertical {
                effects.push(TouchEffect::Halt(id));
            }
            effects
        }
        (_, TouchEvent::Pan { horizontal: true, across: Some((id, at)), .. }) => {
            *state = Some(TouchScroll::Dragging { id, origin: at, horizontal: true });
            Effects::none()
        }
        (Some(t), TouchEvent::Pan { vertical: Some((id, at)), .. }) => {
            // A horizontal viewport the touch caught lets go, and the vertical one takes the pan.
            let origin = if t.horizontal() { at } else { t.origin().unwrap_or(at) };
            *state = Some(TouchScroll::Dragging { id, origin, horizontal: false });
            Effects::none()
        }
        (Some(t), TouchEvent::Pan { .. }) if t.horizontal() => {
            *state = Some(TouchScroll::Coasting { id: t.id(), horizontal: true, touch_origin: true });
            Effects::none()
        }
        (_, TouchEvent::Pan { .. }) => Effects::none(),
        (Some(t), TouchEvent::Up { id, velocity, touch_origin }) => {
            *state = Some(TouchScroll::Coasting { id: t.id(), horizontal: t.horizontal(), touch_origin });
            if Some(t.id()) == id {
                Effects::one(TouchEffect::Fling { id: t.id(), horizontal: t.horizontal(), velocity, touch_origin })
            } else {
                Effects::none()
            }
        }
        (Some(TouchScroll::Dragging { id: held, origin, horizontal }), TouchEvent::Move { id, d }) if held == id => {
            Effects::one(TouchEffect::Pan { id, origin, horizontal, d })
        }
        (Some(t), TouchEvent::Tick { id, horizontal, overflow, dt }) if t.id() == id && t.horizontal() == horizontal => {
            if let TouchScroll::Coasting { touch_origin, .. } = t {
                Effects::one(TouchEffect::Coast { id, horizontal, overflow, dt, touch_origin })
            } else {
                Effects::one(TouchEffect::Hold { id, horizontal, overflow })
            }
        }
        (Some(t), TouchEvent::Settled { moving: false }) if t.coasting() => {
            *state = None;
            Effects::none()
        }
        (Some(TouchScroll::Held { id: held, origin, horizontal: h }), TouchEvent::AnchorShift { id, horizontal, delta })
            if held == id && h == horizontal =>
        {
            *state = Some(TouchScroll::Held { id: held, origin: origin + delta, horizontal: h });
            Effects::none()
        }
        (Some(TouchScroll::Dragging { id: held, origin, horizontal: h }), TouchEvent::AnchorShift { id, horizontal, delta })
            if held == id && h == horizontal =>
        {
            *state = Some(TouchScroll::Dragging { id: held, origin: origin + delta, horizontal: h });
            Effects::none()
        }
        (_, _) => Effects::none(),
    }
}

/// A critically damped edge return, integrated exactly for variable frame times.
pub(in crate::runtime) fn rebound(offset: f64, velocity: f32, target: f64, dt: f32) -> (f64, f32) {
    let k = crate::scroll_physics::scroll_physics().rebound_rate;
    let dt = f64::from(dt);
    let displacement = offset - target;
    let b = f64::from(velocity) + k * displacement;
    let decay = (-k * dt).exp();
    (target + (displacement + b * dt) * decay, ((f64::from(velocity) - k * b * dt) * decay) as f32)
}

/// The velocity a return to the edge starts with, for a viewport `displacement` points past it
/// that was moving at `velocity`: Rune's own physics carries the velocity unchanged; a shaped
/// return ([`crate::ScrollPhysics::APPKIT`]) carries a fraction of it and, with `rebound_kick`,
/// starts moving back at once, so the motion is `(x0 + carry * v0 * t) * exp(-rate * t)`.
pub(in crate::runtime) fn rebound_entry(displacement: f64, velocity: f32) -> f32 {
    entry_with(displacement, velocity, crate::scroll_physics::scroll_physics().rebound_carry)
}

/// [`rebound_entry`] for fingers that lift past an edge: while they still pull away from the
/// content, the fraction of their speed carried is [`crate::ScrollPhysics::lift_carry`];
/// moving back towards it, `rebound_carry` as before.
fn lift_entry(displacement: f64, velocity: f32) -> f32 {
    let p = crate::scroll_physics::scroll_physics();
    let outwards = f64::from(velocity) * displacement > 0.0;
    entry_with(displacement, velocity, if outwards { p.lift_carry } else { p.rebound_carry })
}

fn entry_with(displacement: f64, velocity: f32, carry: f32) -> f32 {
    let p = crate::scroll_physics::scroll_physics();
    let kick = if p.rebound_kick { p.rebound_rate * displacement } else { 0.0 };
    (f64::from(velocity * carry) - kick) as f32
}

/// The speed an axis that fingers let go at `offset` (against `[0.0, max]`, the stretch tending
/// to `len`) while moving at `velocity` (offset per second) goes on with, for every view alike:
/// a pan locked to one axis ([`TouchEffect::Fling`]), a free pan's axes
/// (`runtime/scroll/free_pan.rs`) and a return a touch caught and let go
/// (`trackpad_release_catch`). In range, the velocity itself. Past an edge, under a shaped
/// return, the return's start ([`lift_entry`], which carries `lift_carry` of a speed away from
/// the content); and
/// when the fingers lift while moving back towards the content, the speed that carries the
/// content on into it ([`through_entry`]), when that is faster.
pub(in crate::runtime) fn lift_speed(offset: f64, max: f64, velocity: f32, len: f64) -> f32 {
    let edge = offset.clamp(0.0, max);
    if offset == edge || !crate::scroll_physics::scroll_physics().shaped_entry() {
        return velocity;
    }
    let entry = lift_entry(offset - edge, velocity);
    through_entry(offset, edge, velocity, len, max).map_or(entry, |t| if t.abs() > entry.abs() { t } else { entry })
}

/// The speed a return from `off` (past `edge`) starts with when fingers lift while moving back
/// towards the content at `v`, so that it crosses the edge at the speed a glide from where the
/// fingers are (the stretch undone: `inv_rubber_band_in`) would have there, and glides on from
/// it. `None` when `v` points away from the content, or when that glide would stop before the
/// edge (the return is then the usual one).
///
/// The return is `x(t) = (x0 + b t) e^(-k t)` ([`rebound`], rate `k`), from `x0` past the edge;
/// it crosses the edge at `t = |x0| / b` with speed `b e^(-k |x0| / b)`, which grows with `b`, so
/// `b` is found by bisection between that speed and that speed plus `k |x0|`. Its starting speed
/// is `b + k |x0|` towards the content.
fn through_entry(off: f64, edge: f64, v: f32, len: f64, max: f64) -> Option<f32> {
    let past = off - edge;
    if past == 0.0 || f64::from(v) * past >= 0.0 {
        return None;
    }
    let raw = inv_rubber_band_in(off, max, len);
    let tau = crate::scroll_physics::glide_time_to(v, edge - raw)?;
    let w = f64::from(crate::scroll_physics::glide_speed_after(v, tau).abs());
    if w <= 0.0 {
        return None;
    }
    let k = crate::scroll_physics::scroll_physics().rebound_rate;
    let a = past.abs();
    let (mut lo, mut hi) = (w, w + k * a);
    for _ in 0..60 {
        let b = 0.5 * (lo + hi);
        if b * (-k * a / b).exp() < w { lo = b } else { hi = b }
    }
    Some((-past.signum() * (0.5 * (lo + hi) + k * a)) as f32)
}

impl RuntimeCore {
    /// Returns `Some(CaughtScroll)` when viewport `id` on axis `horizontal` is actively coasting
    /// (`|v| >= CATCH_MOMENTUM_VEL`) or overscrolled/rebounding past `[0.0, max]`.
    fn caught_scroll_on(&self, id: NodeId, horizontal: bool) -> Option<CaughtScroll> {
        let st = self.scroll.scrolls.get(&id)?;
        let (v, offset, max) = if horizontal {
            (st.x.coast(), st.x.offset, st.x.max)
        } else {
            (st.coast(), st.offset, st.max)
        };
        let velocity = if v.is_finite() { v } else { 0.0 };
        let overscrolled = offset < -CATCH_OVERSCROLL_EPS || offset > max + CATCH_OVERSCROLL_EPS;
        (velocity.abs() >= CATCH_MOMENTUM_VEL || overscrolled)
            .then_some(CaughtScroll { id, horizontal, velocity })
    }

    /// Converts a caught viewport's logical offset velocity (pt/s) into finger-coordinate
    /// velocity (screen `+x` right, `+y` down), matching `VelocityTrack` and `TouchEffect::Fling`
    /// across vertical, horizontal LTR, and horizontal RTL (`AxisScroll::toward`) viewports.
    pub(in crate::runtime) fn caught_finger_velocity(&self, caught: CaughtScroll) -> f32 {
        if !caught.velocity.is_finite() {
            return 0.0;
        }
        if caught.horizontal {
            self.scroll.scrolls.get(&caught.id)
                .map_or(-caught.velocity, |st| st.x.toward(f64::from(caught.velocity)) as f32)
        } else {
            -caught.velocity
        }
    }

    /// Unbanded pan origin for viewport `id` on axis `horizontal`, inverting `rubber_band` when
    /// overscrolled so resuming a caught rebound continues monotonically with zero backward snap.
    fn touch_pan_origin(&self, id: NodeId, horizontal: bool) -> Option<f64> {
        let rubber = self.allows_rubber_band(id, horizontal);
        let len = self.rubber_len(id, horizontal);
        self.scroll.scrolls.get(&id).map(|st| {
            let (offset, max) = if horizontal { (st.x.offset, st.x.max) } else { (st.offset, st.max) };
            if rubber { inv_rubber_band_in(offset, max, len) } else { offset }
        })
    }

    /// The length a pull past an end of viewport `id` on `horizontal` stretches towards
    /// (`ScrollPhysics::rubber_length`): `rubber_dim`, or the viewport's own length.
    pub(in crate::runtime) fn rubber_len(&self, id: NodeId, horizontal: bool) -> f64 {
        let port = self.tree.node_index.get(&id).map_or(0.0, |&i| {
            let l = &self.tree.nodes[i].local;
            f64::from(if horizontal { l.w } else { l.h })
        });
        crate::scroll_physics::rubber_len(port)
    }

    /// A touch went down: it stops the momentum of the viewports under it and holds the
    /// vertical one until the pan picks its axis (`touch_scroll_pan`). A horizontal one still
    /// settling from an earlier touch (momentum or its edge return) holds where the finger
    /// caught it instead. Returns both the vertical viewport and any viewport caught mid-coast
    /// or mid-rebound before its motion is halted.
    pub(in crate::runtime) fn touch_scroll_start(&mut self, x: f32, y: f32) -> TouchScrollStart {
        let across = self.bounce_only_at(x, y, true, crate::runtime::gesture_dispatch::WheelStart::Unknown)
            .or_else(|| self.scroll_at_axis(x, y, true))
            .and_then(|id| self.touch_pan_origin(id, true).map(|o| (id, o)));
        let vertical = self.bounce_only_at(x, y, false, crate::runtime::gesture_dispatch::WheelStart::Unknown).or_else(|| self.scroll_at(x, y));
        if let Some(id) = vertical && let Some(st) = self.scroll.scrolls.get_mut(&id) {
            st.fold_slack();
        }
        let across_caught = across.and_then(|(id, _)| self.caught_scroll_on(id, true));
        let vertical_caught = vertical.and_then(|id| self.caught_scroll_on(id, false));
        let active_horizontal = matches!(
            (self.pointer.touch_scroll(), across),
            (Some(t), Some((id, _))) if t.horizontal() && t.id() == id
        );
        let caught = if active_horizontal {
            across_caught.or(vertical_caught)
        } else {
            vertical_caught.or(across_caught)
        };
        let held = vertical.and_then(|id| self.touch_pan_origin(id, false).map(|o| (id, o)));
        self.step_touch(TouchEvent::Down { across, vertical: held });
        TouchScrollStart { vertical, caught }
    }

    /// The touch that went down at (x, y) started panning, mostly horizontally or not: a
    /// horizontal pan takes the innermost horizontal viewport there, and any other pan stays
    /// with the vertical one. Returns the viewport and whether it moves horizontally.
    pub(in crate::runtime) fn touch_scroll_pan(&mut self, x: f32, y: f32, horizontal: bool, vertical: Option<NodeId>) -> (Option<NodeId>, bool) {
        let across = horizontal
            .then(|| self.bounce_only_at(x, y, true, crate::runtime::gesture_dispatch::WheelStart::Unknown).or_else(|| self.scroll_at_axis(x, y, true)))
            .flatten()
            .and_then(|id| self.touch_pan_origin(id, true).map(|o| (id, o)));
        let held = vertical.and_then(|id| self.touch_pan_origin(id, false).map(|o| (id, o)));
        self.step_touch(TouchEvent::Pan { horizontal, across, vertical: held });
        match across {
            Some((id, _)) => (Some(id), true),
            None => (vertical, false),
        }
    }

    /// The pan moved `d` points along its axis from where the touch went down.
    pub(in crate::runtime) fn touch_scroll_move(&mut self, id: NodeId, d: f32) {
        self.step_touch(TouchEvent::Move { id, d });
    }

    /// The touch lifted from viewport `id` (None when it held none) with `velocity` along its
    /// axis. Whatever it held lets go, a viewport it caught without panning included.
    pub(in crate::runtime) fn touch_scroll_end(&mut self, id: Option<NodeId>, velocity: f32) {
        self.step_touch(TouchEvent::Up { id, velocity, touch_origin: true });
    }

    /// Phased trackpad fingers lifted from viewport `id` with `velocity` along its axis, using the
    /// default `1.0 pt/s` coast stop and snap-projection threshold instead of touchscreen `10.0 pt/s`.
    pub(in crate::runtime) fn trackpad_scroll_end(&mut self, id: Option<NodeId>, velocity: f32) {
        self.step_touch(TouchEvent::Up { id, velocity, touch_origin: false });
    }

    #[inline]
    fn is_touch_viewport_hidden(&self, id: NodeId) -> bool {
        self.tree.node_index.get(&id).is_some_and(|&i| self.tree.nodes[i].hidden())
    }

    /// Own the touched viewport's panned axis through momentum and its edge return. Other
    /// viewports use the native wheel path, including native clamping and stick-to-bottom.
    pub(in crate::runtime) fn step_touch_scroll(&mut self, id: NodeId, overflow: f64, dt: f32, horizontal: bool) -> Option<bool> {
        if self.is_touch_viewport_hidden(id) {
            return None;
        }
        // A two-way viewport panned freely (`runtime/scroll/free_pan.rs`) holds both axes.
        if let Some(active) = self.free_pan_hold(id, horizontal, overflow) {
            return Some(active);
        }
        let effects = step(self.pointer.touch_scroll_mut(), TouchEvent::Tick { id, horizontal, overflow, dt });
        self.apply_touch(effects)
    }

    /// Step the pan and carry out what the transition asked for.
    fn step_touch(&mut self, event: TouchEvent) {
        let effects = step(self.pointer.touch_scroll_mut(), event);
        let _ = self.apply_touch(effects);
    }

    /// Carry out what a touch transition asked for on the scroll viewports: the drag's and the
    /// coast's math lives here, and a coast reports whether its viewport is still moving.
    fn apply_touch(&mut self, effects: Effects<TouchEffect>) -> Option<bool> {
        let mut active = None;
        for effect in effects {
            match effect {
                TouchEffect::Halt(id) => {
                    if let Some(st) = self.scroll.scrolls.get_mut(&id) {
                        st.halt();
                        st.clear_fling_axis(1);
                    }
                    self.cancel_glide_reveal_for(id);
                }
                TouchEffect::StopAcross(id) => {
                    if let Some(st) = self.scroll.scrolls.get_mut(&id)
                        && (matches!(st.x.motion, XMotion::Momentum(_) | XMotion::Wheel(_) | XMotion::Glide { snap: true, .. })
                            || st.coast_elastic[0]
                            || st.fling_snap[0])
                    {
                        st.x.motion = XMotion::Rest;
                        st.clear_fling_axis(0);
                    }
                }
                TouchEffect::Fling { id, horizontal, velocity, touch_origin } => {
                    if self.is_touch_viewport_hidden(id) { continue; }
                    let cap = crate::scroll_physics::scroll_physics().max_glide_speed;
                    let clamped = f64::from(velocity.clamp(-cap, cap));
                    let Some(offset_vel) = self.scroll.scrolls.get(&id).map(|st| {
                        if horizontal { st.x.toward(clamped) as f32 } else { -clamped as f32 }
                    }) else { continue };
                    let at_wall = !self.allows_rubber_band(id, horizontal)
                        && self.scroll.scrolls.get(&id).is_some_and(|st| {
                            let (off, max) = if horizontal { (st.x.offset, st.x.max) } else { (st.offset, st.max) };
                            (off <= 0.0 && offset_vel < 0.0) || (off >= max && offset_vel > 0.0)
                        });
                    if at_wall {
                        if !horizontal {
                            let stick = self.tree.node_index.get(&id)
                                .and_then(|&i| self.tree.nodes[i].scroll)
                                .is_some_and(|s| s.stick_bottom);
                            if let Some(st) = self.scroll.scrolls.get_mut(&id) {
                                st.land(stick);
                            }
                        } else if let Some(st) = self.scroll.scrolls.get_mut(&id) {
                            st.x.motion = XMotion::Rest;
                        }
                        *self.pointer.touch_scroll_mut() = None;
                        self.snap_at_rest(id, horizontal);
                        continue;
                    }
                    if self.start_snap_fling_with_stop(id, horizontal, offset_vel, coast_stop_vel(touch_origin), false) {
                        *self.pointer.touch_scroll_mut() = None;
                        continue;
                    }
                    if let Some(st) = self.scroll.scrolls.get_mut(&id) {
                        let (off, max) = if horizontal { (st.x.offset, st.x.max) } else { (st.offset, st.max) };
                        let offset_vel = lift_speed(off, max, offset_vel, st.rubber_len[usize::from(!horizontal)]);
                        if horizontal { st.x.set_coast(offset_vel) } else { st.mode = st.mode.to_momentum(offset_vel) }
                    }
                }
                TouchEffect::Pan { id, origin, horizontal, d } => {
                    if self.is_touch_viewport_hidden(id) { continue; }
                    let allow_rubber = self.allows_rubber_band(id, horizontal);
                    let len = self.rubber_len(id, horizontal);
                    let (track_hand, now) = (self.tracks_hand_scroll_hover(), self.now_clock());
                    let Some(st) = self.scroll.scrolls.get_mut(&id) else { continue };
                    st.rubber_len[usize::from(!horizontal)] = len;
                    let toward = if horizontal { st.x.toward(f64::from(d)) } else { -f64::from(d) };
                    let (offset, max) = st.axis(horizontal);
                    let before = *offset;
                    let raw = origin + toward;
                    let clamped = raw.clamp(0.0, max);
                    *offset = if allow_rubber { rubber_band_in(raw, max, len) } else { clamped };
                    let moved = (*offset - before).abs() > 1e-6;
                    let axis = if horizontal { 0 } else { 1 };
                    st.clear_fling_axis(axis);
                    if !horizontal { st.mode = st.mode.to_rest(); }
                    st.moved();
                    if moved {
                        st.note_source(crate::ScrollSource::Direct);
                    }
                    if moved && track_hand {
                        self.note_hand_scroll_step(id, now);
                    }
                    if !horizontal { self.cancel_glide_reveal_for(id); }
                    self.scroll_cancels_press(id);
                    if !allow_rubber && (clamped - raw).abs() > 1e-6 {
                        self.step_touch(TouchEvent::AnchorShift { id, horizontal, delta: clamped - raw });
                    }
                }
                TouchEffect::Hold { id, horizontal, overflow } => {
                    if self.is_touch_viewport_hidden(id) { continue; }
                    let allow_rubber = self.allows_rubber_band(id, horizontal);
                    let len = self.rubber_len(id, horizontal);
                    let trackpad_hold = match self.scroll.trackpad_state() {
                        scroll_trackpad::State::Panning { id: tp_id, horizontal: tp_h, .. } => {
                            tp_id == id && tp_h == horizontal
                        }
                        scroll_trackpad::State::Armed { .. } => {
                            matches!(
                                self.pointer.touch_scroll(),
                                Some(TouchScroll::Held { id: tid, horizontal: th, .. })
                                    if tid == id && th == horizontal
                            )
                        }
                        scroll_trackpad::State::Idle => false,
                    };
                    let correction = {
                        let Some(st) = self.scroll.scrolls.get_mut(&id) else { continue };
                        let (offset, old_max) = st.axis(horizontal);
                        let old_raw = inv_rubber_band_in(*offset, old_max, len);
                        let max = overflow.max(0.0);
                        // Direct finger drag stays rubber-banded under reduced motion so
                        // pull-to-refresh still sees overscroll; synthesized trackpad holds,
                        // per-viewport `OverscrollBehavior::None`, and deliberate settle cuts
                        // still clamp while held (`Coast` skips the spring return on release).
                        if self.settled || !allow_rubber || (self.reduced_motion && trackpad_hold) {
                            *offset = offset.clamp(0.0, max);
                        }
                        // Bounds can expand or shrink past the elastic edge mid-drag (for
                        // example, a page joining below while held in bottom overscroll). Rebase
                        // the raw pan origin so the next move continues from the held offset.
                        let correction = inv_rubber_band_in(*offset, max, len) - old_raw;
                        if horizontal { st.x.max = max; } else { st.max = max; }
                        let _ = mode::step(&mut st.mode, ModeEvent::Hold);
                        correction
                    };
                    if correction.is_finite() && correction.abs() > 1e-6 {
                        self.step_touch(TouchEvent::AnchorShift { id, horizontal, delta: correction });
                    }
                    active = Some(false);
                }
                TouchEffect::Coast { id, horizontal, overflow, dt, touch_origin } => {
                    if self.is_touch_viewport_hidden(id) { continue; }
                    let allow_rubber = self.allows_rubber_band(id, horizontal);
                    let (track_hand, now) = (self.tracks_hand_scroll_hover(), self.clock);
                    let (moving, hand_stepped) = {
                        let Some(st) = self.scroll.scrolls.get_mut(&id) else { continue };
                        if horizontal { st.x.max = overflow.max(0.0); } else { st.max = overflow.max(0.0); }
                        let v0 = if horizontal { st.x.coast() } else { st.coast() };
                        let (offset, max) = st.axis(horizontal);
                        let before = *offset;
                        let edge = offset.clamp(0.0, max);
                        // The one elastic coast every view glides, stops and returns through.
                        let brake = if touch_origin { scroll_fling::CoastBrake::Touch } else { scroll_fling::CoastBrake::Trackpad };
                        let instant = self.reduced_motion || self.settled;
                        let (v, moving, source, moved) =
                            scroll_fling::step_elastic_coast(offset, v0, max, dt, allow_rubber, instant, brake);
                        let _ = mode::step(&mut st.mode, ModeEvent::Coast { moving: v0.abs() > 1.0 || before != edge, source });
                        if horizontal { st.x.set_coast(v); } else if v != 0.0 { st.mode = st.mode.to_momentum(v); } else { st.halt(); }
                        (moving, moved && track_hand && dt > 0.0)
                    };
                    if hand_stepped {
                        self.note_hand_scroll_frame(id, now);
                    }
                    self.step_touch(TouchEvent::Settled { moving });
                    if moving && self.paint.has_active_retained_layers() {
                        self.request_lazy_pose_arm_for_touch_coast(id);
                    }
                    active = Some(moving);
                }
            }
        }
        active
    }
}

#[cfg(test)]
#[path = "touch_tests.rs"]
mod tests;
