//! A phased trackpad gesture over a viewport that scrolls both ways and pans freely
//! (`El::free_pan` on an `El::scroll_xy` viewport): both axes follow the fingers from the first
//! movement, as AppKit's `NSScrollView` does with `usesPredominantAxisScrolling` off, instead of
//! the gesture locking to its dominant axis (`runtime/scroll/x.rs`).
//!
//! Each axis stretches past its own edges while the fingers pull, with the stretch of the
//! physics in effect, and is released on its own when they lift: it glides from its own release
//! speed (measured as a single-axis pan measures it) and returns from its own edge, through the
//! per-axis elastic coast `Tx::fling` uses (`ScrollState::coast_elastic`). Measured against
//! AppKit in the macOS test VM, its glide after a diagonal flick is two such per-axis glides,
//! not one along the flick's direction: the slower axis stops first.
//!
//! Only synthesized trackpad scrolling (`Runtime::set_trackpad_momentum`) pans freely; a mouse
//! wheel, the keyboard and touchscreens keep their own behaviour.
use super::*;
use crate::machine::Attempt;
use crate::runtime::scroll_trackpad::VelocityTrack;

/// A free pan in progress: the viewport, where each axis started (`[x, y]`, unstretched, in
/// the viewport's own offsets), how far the fingers have moved on each axis since (finger
/// coordinates: positive moves content right and down), and each axis's recent movements.
#[derive(Clone, Copy, Debug)]
pub(in crate::runtime) struct FreePan {
    gesture: Attempt,
    id: NodeId,
    origin: [f64; 2],
    travel: [f32; 2],
    vel: [VelocityTrack; 2],
}

impl RuntimeCore {
    /// The viewport a trackpad gesture at (x, y) pans freely, if any: the innermost scroll
    /// viewport where the gesture starts, when it scrolls both ways and has `El::free_pan`.
    pub(in crate::runtime) fn free_pan_target(
        &self,
        x: f32,
        y: f32,
        start: crate::runtime::gesture_dispatch::WheelStart,
    ) -> Option<NodeId> {
        let mut at = match start {
            crate::runtime::gesture_dispatch::WheelStart::At(s) => s,
            crate::runtime::gesture_dispatch::WheelStart::Unknown => self.chain_start(x, y),
        };
        while let Some(i) = at {
            let n = &self.tree.nodes[i];
            if self.is_scroll_viewport(i, true) || self.is_scroll_viewport(i, false) {
                let both = self.is_scroll_viewport(i, true) && self.is_scroll_viewport(i, false);
                return (both && n.scroll_edges.free_pan && self.scroll.scrolls.contains_key(&n.id)).then_some(n.id);
            }
            at = n.parent();
        }
        None
    }

    /// The viewport gesture `gesture` pans freely, once its first movement or touch picked one.
    pub(in crate::runtime) fn free_pan_of(&self, gesture: Attempt) -> Option<NodeId> {
        self.scroll.free_pan.filter(|f| f.gesture == gesture).map(|f| f.id)
    }

    /// Whether a free pan holds a viewport (fingers down on it).
    #[inline]
    pub(in crate::runtime) fn free_pan_active(&self) -> bool {
        self.scroll.free_pan.is_some()
    }

    /// The fingers took viewport `id` for `gesture`: whatever it was doing on either axis (a
    /// glide, a return from an edge) stops where it is, and the pan starts from there.
    pub(in crate::runtime) fn free_pan_begin(&mut self, gesture: Attempt, id: NodeId) {
        if self.free_pan_of(gesture) == Some(id) {
            return;
        }
        if let Some(t) = self.pointer.touch_scroll()
            && t.id() == id
        {
            *self.pointer.touch_scroll_mut() = None;
        }
        let now = self.input_clock();
        let lens = [self.rubber_len(id, true), self.rubber_len(id, false)];
        let rubber = [self.allows_rubber_band(id, true), self.allows_rubber_band(id, false)];
        let Some(st) = self.scroll.scrolls.get_mut(&id) else { return };
        st.fold_slack();
        st.x.motion = XMotion::Rest;
        st.mode = st.mode.to_rest();
        st.clear_fling_axis(0);
        st.clear_fling_axis(1);
        st.rubber_len = lens;
        let unstretched = |offset: f64, max: f64, axis: usize| {
            if rubber[axis] { scroll_touch::inv_rubber_band_in(offset, max, lens[axis]) } else { offset.clamp(0.0, max) }
        };
        let origin = [unstretched(st.x.offset, st.x.max, 0), unstretched(st.offset, st.max, 1)];
        self.scroll.free_pan = Some(FreePan {
            gesture,
            id,
            origin,
            travel: [0.0, 0.0],
            vel: [VelocityTrack::new(now, 0.0), VelocityTrack::new(now, 0.0)],
        });
        self.cancel_glide_reveal_for(id);
    }

    /// The fingers moved (dx, dy) points over a free pan: both axes follow, each stretching past
    /// its own edges.
    pub(in crate::runtime) fn free_pan_delta(&mut self, dx: f32, dy: f32) {
        let Some(mut pan) = self.scroll.free_pan else { return };
        self.wheel_input_begins();
        let now = self.input_clock();
        let id = pan.id;
        let instant = self.reduced_motion || self.settled;
        let rubber = [self.allows_rubber_band(id, true) && !instant, self.allows_rubber_band(id, false) && !instant];
        let (track_hand, clock) = (self.tracks_hand_scroll_hover(), self.now_clock());
        let mut moved = false;
        {
            let Some(st) = self.scroll.scrolls.get_mut(&id) else {
                self.scroll.free_pan = None;
                return;
            };
            for (axis, d) in [(0usize, dx), (1usize, dy)] {
                // A still axis is recorded too: fingers that turn from one axis to the other
                // leave the first with no speed.
                let horizontal = axis == 0;
                pan.travel[axis] += d;
                pan.vel[axis].record(now, d, pan.travel[axis]);
                if d == 0.0 {
                    continue;
                }
                let toward = if horizontal { st.x.toward(f64::from(pan.travel[axis])) } else { -f64::from(pan.travel[axis]) };
                let len = st.rubber_len[axis];
                let (offset, max) = st.axis(horizontal);
                let raw = pan.origin[axis] + toward;
                let before = *offset;
                *offset = if rubber[axis] { scroll_touch::rubber_band_in(raw, max, len) } else { raw.clamp(0.0, max) };
                if !rubber[axis] && (raw < 0.0 || raw > max) {
                    // Held at the edge: the pan goes on from there when the fingers turn back.
                    pan.origin[axis] += raw.clamp(0.0, max) - raw;
                }
                moved |= (*offset - before).abs() > 1e-6;
            }
            st.x.motion = XMotion::Rest;
            st.mode = st.mode.to_rest();
            st.moved();
            if moved {
                st.note_source(crate::ScrollSource::Direct);
            }
        }
        self.scroll.free_pan = Some(pan);
        if moved && track_hand {
            self.note_hand_scroll_step(id, clock);
        }
        self.cancel_glide_reveal_for(id);
        self.scroll_cancels_press(id);
        log_event!(self, "free-pan {dx:.1} {dy:.1}");
    }

    /// A frame while a free pan holds viewport `id`: the axis keeps the offset the fingers gave
    /// it, stretched past an edge included, instead of the clamp a viewport at rest gets. Its
    /// limit follows a change of the content's or the view's size, and the pan's origin on that
    /// axis moves with it so the next movement goes on from what is drawn (as a held drag does,
    /// `TouchEffect::Hold`). `None` when no free pan holds `id`.
    pub(in crate::runtime) fn free_pan_hold(&mut self, id: NodeId, horizontal: bool, overflow: f64) -> Option<bool> {
        let mut pan = self.scroll.free_pan.filter(|f| f.id == id)?;
        let axis = usize::from(!horizontal);
        let instant = self.reduced_motion || self.settled;
        let rubber = self.allows_rubber_band(id, horizontal) && !instant;
        let st = self.scroll.scrolls.get_mut(&id)?;
        let len = st.rubber_len[axis];
        let (offset, old_max) = st.axis(horizontal);
        let max = overflow.max(0.0);
        if !rubber {
            *offset = offset.clamp(0.0, max);
        }
        if (max - old_max).abs() > 1e-6 {
            let unstretched = |o: f64, m: f64| if rubber { scroll_touch::inv_rubber_band_in(o, m, len) } else { o.clamp(0.0, m) };
            let correction = unstretched(*offset, max) - unstretched(*offset, old_max);
            if correction.is_finite() {
                pan.origin[axis] += correction;
            }
        }
        if horizontal {
            st.x.max = max;
        } else {
            st.max = max;
            let _ = crate::runtime::scroll_mode::step(&mut st.mode, crate::runtime::scroll_mode::Event::Hold);
        }
        self.scroll.free_pan = Some(pan);
        Some(false)
    }

    /// The fingers lifted (`lost`: the gesture was cancelled or the window lost it): each axis
    /// glides from its own release speed, or returns from past its edge, or comes to rest.
    pub(in crate::runtime) fn free_pan_end(&mut self, lost: bool) {
        let Some(pan) = self.scroll.free_pan.take() else { return };
        let id = pan.id;
        let now = self.input_clock();
        let release = crate::scroll_physics::scroll_physics().release;
        let instant = self.reduced_motion || self.settled;
        let stick = self.tree.node_index.get(&id)
            .and_then(|&i| self.tree.nodes[i].scroll)
            .is_some_and(|s| s.stick_bottom);
        let cap = crate::scroll_physics::scroll_physics().max_glide_speed;
        let mut rest = Vec::new();
        for axis in [0usize, 1usize] {
            let horizontal = axis == 0;
            let finger = if lost || instant { 0.0 } else { pan.vel[axis].release_for(now, release).clamp(-cap, cap) };
            let allow_rubber = self.allows_rubber_band(id, horizontal);
            let Some(st) = self.scroll.scrolls.get_mut(&id) else { return };
            let v = if horizontal { st.x.toward(f64::from(finger)) as f32 } else { -finger };
            let (off, max) = if horizontal { (st.x.offset, st.x.max) } else { (st.offset, st.max) };
            let edge = off.clamp(0.0, max);
            let overscrolled = off != edge;
            if instant || (!overscrolled && v.abs() < 1.0) || (!allow_rubber && ((off <= 0.0 && v < 0.0) || (off >= max && v > 0.0))) {
                st.clear_fling_axis(axis);
                if horizontal {
                    st.x.offset = edge;
                    st.x.motion = XMotion::Rest;
                } else {
                    st.offset = edge;
                    st.land(stick);
                }
                rest.push(horizontal);
                continue;
            }
            let v = if overscrolled && crate::scroll_physics::scroll_physics().shaped_entry() {
                let entry = scroll_touch::rebound_entry(off - edge, v);
                // Fingers that lift while moving back from past the edge carry on into the
                // content, as AppKit's do, instead of the return's stop at the edge.
                through_entry(off, edge, v, st.rubber_len[axis], max).map_or(entry, |t| if t.abs() > entry.abs() { t } else { entry })
            } else {
                v
            };
            if horizontal {
                st.x.motion = if v != 0.0 { XMotion::Momentum(v) } else { XMotion::Rest };
            } else if v != 0.0 {
                st.mode = st.mode.to_momentum(v);
            } else {
                st.halt();
            }
            st.coast_elastic[axis] = true;
            st.coast_decel[axis] = 0.0;
            st.coast_keep_reduced[axis] = false;
            st.fling_snap[axis] = false;
        }
        for horizontal in rest {
            self.snap_at_rest(id, horizontal);
        }
    }
}

/// The speed a return from `off` (past `edge`) starts with when fingers lift while moving back
/// towards the content at `v`, so that it crosses the edge at the speed a glide from where the
/// fingers are (the stretch undone: `inv_rubber_band_in`) would have there, and glides on from
/// it. `None` when `v` points away from the content, or when that glide would stop before the
/// edge (the return is then the usual one).
///
/// The return is `x(t) = (x0 + b t) e^(-k t)` (`scroll_touch::rebound`, rate `k`), from `x0` past
/// the edge; it crosses the edge at `t = |x0| / b` with speed `b e^(-k |x0| / b)`, which grows
/// with `b`, so `b` is found by bisection between that speed and that speed plus `k |x0|`. Its
/// starting speed is `b + k |x0|` towards the content.
fn through_entry(off: f64, edge: f64, v: f32, len: f64, max: f64) -> Option<f32> {
    let past = off - edge;
    if past == 0.0 || f64::from(v) * past >= 0.0 {
        return None;
    }
    let raw = scroll_touch::inv_rubber_band_in(off, max, len);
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
