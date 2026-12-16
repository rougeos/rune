//! The platform's momentum followed with the renderer's own edges
//! ([`ScrollPhysics::system_momentum`](crate::ScrollPhysics::system_momentum)).
//!
//! The fingers pan and stretch as with the renderer's own trackpad scrolling, but lifting them in
//! bounds starts no coast of its own: the platform's momentum events (macOS) move the viewport
//! the fingers left, point for point. When that glide would cross an end, it stops at the end and
//! leaves with the glide's speed, so the stretch and return past the end are the renderer's own,
//! as for its own coast; the rest of that momentum is ignored. Fingers lifted past an end return
//! from there, and the momentum that follows is ignored too.

use super::*;
use crate::machine::Effects;

/// Where the platform's momentum after a lift stands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::runtime) enum SystemGlide {
    /// Nothing to follow: no lift yet, or the fingers are down again.
    #[default]
    Idle,
    /// The fingers lifted from viewport `id` at `at`, in bounds: momentum moves it from there.
    Lifted { id: NodeId, horizontal: bool, at: f64 },
    /// Momentum moves viewport `id`: `travel` points so far. `trail` holds the momentum's own
    /// travel two events back and one back, `(time, travel)`, for its speed where it reaches an
    /// end.
    Gliding { id: NodeId, horizontal: bool, travel: f32, trail: Trail },
    /// The glide reached an end, or the fingers lifted past one: the rest is ignored.
    Spent,
}

/// The momentum's travel at its last two events, `(time, travel)`, oldest first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) struct Trail {
    back: [(f64, f32); 2],
}

impl Trail {
    fn from_lift(at: f64) -> Self {
        Trail { back: [(at, 0.0); 2] }
    }

    /// Adds a delta at `at`; the speed over the last two intervals, in points per second (the
    /// momentum decelerates smoothly, so a short span is the speed it arrives with; two
    /// intervals, so one late event does not double it).
    fn push(&mut self, at: f64, delta: f32) -> f32 {
        let (t0, s0) = self.back[0];
        let sum = self.back[1].1 + delta;
        self.back = [self.back[1], (at, sum)];
        let span = at - t0;
        if span > 1e-4 { (f64::from(sum - s0) / span) as f32 } else { 0.0 }
    }
}

impl SystemGlide {
    /// The viewport and axis momentum moves now, if any.
    fn target(&self) -> Option<(NodeId, bool)> {
        match *self {
            SystemGlide::Lifted { id, horizontal, .. } | SystemGlide::Gliding { id, horizontal, .. } => {
                Some((id, horizontal))
            }
            SystemGlide::Idle | SystemGlide::Spent => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) enum Event {
    /// The fingers lifted from viewport `id` at `at`; `overscrolled`: past an end.
    Lift { id: NodeId, horizontal: bool, at: f64, overscrolled: bool },
    /// The fingers touched down.
    Touch,
    /// A momentum delta along the target's axis at `at`; `room`: how far the viewport can move
    /// that way before an end.
    Delta { delta: f32, at: f64, room: f32 },
    /// The momentum ended.
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::runtime) enum Effect {
    /// Hold viewport `id` from its current offset, as a pan does.
    Start { id: NodeId, horizontal: bool },
    /// Move it `travel` points from where it was held.
    Move { id: NodeId, travel: f32 },
    /// Let it go at `velocity` points per second: past an end, the stretch and return.
    Release { id: NodeId, horizontal: bool, velocity: f32 },
}

pub(in crate::runtime) fn step(state: &mut SystemGlide, event: Event) -> Effects<Effect> {
    match (*state, event) {
        (_, Event::Lift { id, horizontal, at, overscrolled }) => {
            *state = if overscrolled { SystemGlide::Spent } else { SystemGlide::Lifted { id, horizontal, at } };
            Effects::none()
        }
        (SystemGlide::Gliding { id, horizontal, .. }, Event::Touch | Event::End) => {
            *state = SystemGlide::Idle;
            Effects::one(Effect::Release { id, horizontal, velocity: 0.0 })
        }
        (_, Event::Touch | Event::End) => {
            *state = SystemGlide::Idle;
            Effects::none()
        }
        (SystemGlide::Lifted { id, horizontal, at: lift }, Event::Delta { delta, at, room }) => {
            let mut effects = Effects::one(Effect::Start { id, horizontal });
            glide(state, id, horizontal, 0.0, Trail::from_lift(lift), delta, at, room, &mut effects);
            effects
        }
        (SystemGlide::Gliding { id, horizontal, travel, trail }, Event::Delta { delta, at, room }) => {
            let mut effects = Effects::none();
            glide(state, id, horizontal, travel, trail, delta, at, room, &mut effects);
            effects
        }
        (SystemGlide::Idle | SystemGlide::Spent, Event::Delta { .. }) => Effects::none(),
    }
}

#[allow(clippy::too_many_arguments)]
fn glide(
    state: &mut SystemGlide,
    id: NodeId,
    horizontal: bool,
    travel: f32,
    mut trail: Trail,
    delta: f32,
    at: f64,
    room: f32,
    effects: &mut Effects<Effect>,
) {
    let speed = trail.push(at, delta);
    if delta.abs() <= room {
        let travel = travel + delta;
        *state = SystemGlide::Gliding { id, horizontal, travel, trail };
        if delta != 0.0 {
            effects.push(Effect::Move { id, travel });
        }
        return;
    }
    // Up to the end, then off it at the glide's own speed.
    let travel = travel + room.max(0.0).copysign(delta);
    *state = SystemGlide::Spent;
    effects.push(Effect::Move { id, travel });
    effects.push(Effect::Release { id, horizontal, velocity: speed });
}

impl RuntimeCore {
    /// The platform's momentum moves what the fingers left (`ScrollPhysics::system_momentum`
    /// with the renderer's own trackpad scrolling on).
    pub(crate) fn follows_system_momentum(&self) -> bool {
        self.scroll.trackpad_momentum() && crate::scroll_physics::scroll_physics().system_momentum
    }

    /// The fingers lifted from viewport `id` with release `velocity`: the velocity the pan lets
    /// go with. Following the platform's momentum, none in bounds (the momentum moves it).
    pub(in crate::runtime) fn system_glide_lift(&mut self, id: NodeId, horizontal: bool, velocity: f32) -> f32 {
        if !self.follows_system_momentum() {
            return velocity;
        }
        let overscrolled = self.scroll.scrolls.get(&id).is_some_and(|st| {
            let (off, max) = if horizontal { (st.x.offset, st.x.max) } else { (st.offset, st.max) };
            off < 0.0 || off > max
        });
        let at = self.input_clock();
        self.step_system_glide(Event::Lift { id, horizontal, at, overscrolled });
        if overscrolled { velocity } else { 0.0 }
    }

    /// The fingers touched down: whatever the momentum was moving stops.
    pub(in crate::runtime) fn system_glide_touch(&mut self) {
        if !matches!(self.scroll.system_glide, SystemGlide::Idle) {
            self.step_system_glide(Event::Touch);
        }
    }

    /// One of the platform's momentum events, following it (`follows_system_momentum`).
    pub(in crate::runtime) fn system_momentum_event(&mut self, ev: crate::WheelEvent) {
        if let Some((id, horizontal)) = self.scroll.system_glide.target() {
            let delta = if horizontal { ev.dx } else { ev.dy };
            if delta != 0.0 {
                let Some(room) = self.scroll.scrolls.get(&id).map(|st| {
                    let (off, max, change) = if horizontal {
                        (st.x.offset, st.x.max, st.x.toward(f64::from(delta)))
                    } else {
                        (st.offset, st.max, -f64::from(delta))
                    };
                    (if change < 0.0 { off } else { max - off }).max(0.0) as f32
                }) else {
                    self.scroll.system_glide = SystemGlide::Idle;
                    return;
                };
                let at = ev.time.filter(|t| t.is_finite()).unwrap_or_else(|| self.input_clock());
                self.step_system_glide(Event::Delta { delta, at, room });
            }
        }
        if ev.phase == crate::GesturePhase::Ended {
            self.step_system_glide(Event::End);
        }
    }

    fn step_system_glide(&mut self, event: Event) {
        for effect in step(&mut self.scroll.system_glide, event) {
            match effect {
                Effect::Start { id, horizontal } => self.trackpad_start_pan(id, horizontal),
                Effect::Move { id, travel } => {
                    self.wheel_input_begins();
                    self.touch_scroll_move(id, travel);
                }
                Effect::Release { id, horizontal, velocity } => self.trackpad_end_pan(id, horizontal, velocity),
            }
        }
    }
}

#[cfg(test)]
#[path = "system_glide_tests.rs"]
mod tests;
