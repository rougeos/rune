//! Setters for an overlay bar drawn as AppKit's overlay scroller: shown whatever the system
//! preference, held and widened by the pointer anywhere over its strip, its thumb at a chosen gap
//! from the edge, widening at a chosen speed, held for different times after a scroll, a glide and
//! the pointer, paging as AppKit's track does and sized in whole points. All opt-in: the presets
//! keep their own values.

use std::time::Duration;

use rune::Spring;

use super::style::{ScrollBarStyle, ShowMode, Track};

/// The opt-in AppKit overlay settings a [`super::style::Track`] carries; [`Overlay::NONE`] for
/// every preset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Overlay {
    /// With `scroll_only`, the whole strip (not only the thumb) holds the bar and widens it.
    pub(super) strip_holds: bool,
    /// The track's colour paints the thumb's groove, not the whole strip.
    pub(super) groove: bool,
    /// The hold after momentum ends, in place of `hold`.
    pub(super) glide_hold: Option<Duration>,
    /// The hold after the pointer leaves the bar, in place of `hold`.
    pub(super) leave_hold: Option<Duration>,
    /// A trackpad gesture's end (the fingers lifting) starts the hold again on a bar still shown.
    pub(super) lift_holds: bool,
    /// A track press pages by the viewport less this many points, rather than 90% of it.
    pub(super) page_less: Option<f32>,
    /// A track press's page glides on this spring rather than landing at once.
    pub(super) page_glide: Option<Spring>,
    /// The thumb's length floored to whole points and its place rounded to them.
    pub(super) whole_points: bool,
    /// Stretched past an end, the thumb shrinks by the share the stretch hides, pinned to that end.
    pub(super) shrink_past_ends: bool,
    /// More inset at the track's start and at its end than [`Track::inset`], each its own: the
    /// track runs between them (a list under a toolbar, or a rounded corner to clear).
    pub(super) ends: [f32; 2],
}

impl Overlay {
    pub(super) const NONE: Self = Self {
        strip_holds: false,
        groove: false,
        glide_hold: None,
        leave_hold: None,
        lift_holds: false,
        page_less: None,
        page_glide: None,
        whole_points: false,
        shrink_past_ends: false,
        ends: [0.0; 2],
    };
}

impl Track {
    /// The thumb's place and length on a track `len` points long for a viewport at `at`, never
    /// shorter than `min`: in whole points under [`ScrollBarStyle::whole_points`] (the length
    /// the visible share floored, the place rounded, as AppKit's knob), otherwise as
    /// [`super::bar::thumb_along`] gives them.
    pub(super) fn thumb_at(&self, at: rune::ScrollPos, len: f32, min: f32) -> (f32, f32) {
        let a = self.along();
        if !self.ov.whole_points {
            return super::bar::thumb_along(at, len, min, a, self.pixels);
        }
        let (shown, max, off) = (at.viewport[a], at.max[a], at.offset[a]);
        // Stretched past an end (an offset before the start or after the end), the stretch's
        // points of the viewport show no content.
        let past = if !self.ov.shrink_past_ends {
            0.0
        } else if off < 0.0 {
            -off
        } else {
            (off - max.max(0.0)).max(0.0)
        };
        // A hair over the floor so a share that is a whole number in exact arithmetic stays one.
        let l = (len * (shown - past).max(0.0) / (shown + max).max(1.0) + 1e-3).floor().max(min.round()).min(len.max(0.0));
        let top = if past > 0.0 {
            // Pinned to the end it is stretched past.
            if off < 0.0 { 0.0 } else { len - l }
        } else if max > 0.0 {
            ((len - l) * (off / max).clamp(0.0, 1.0)).round()
        } else {
            0.0
        };
        (top, l)
    }

    /// The content offset that puts the thumb's top at `top` on a track `len` points long,
    /// clamped to the ends: [`Self::thumb_at`]'s inverse.
    pub(super) fn offset_at_thumb(&self, at: rune::ScrollPos, len: f32, top: f32, min: f32) -> f32 {
        let a = self.along();
        if !self.ov.whole_points {
            return super::bar::offset_along(at, len, top, min, a, self.pixels);
        }
        // The thumb's travel at its length in place, not shrunk past an end.
        let mut inside = at;
        inside.offset[a] = at.offset[a].clamp(0.0, at.max[a].max(0.0));
        let travel = len - self.thumb_at(inside, len, min).1;
        if travel <= 0.0 {
            return at.offset[a];
        }
        (top / travel * at.max[a]).clamp(0.0, at.max[a])
    }

    /// Where the track starts along the viewport, past [`Track::top`] and the start's own inset
    /// (the inset both ends share is added by the caller).
    pub(super) fn start(&self) -> f32 {
        self.top + self.ov.ends[0]
    }

    /// The hold after a frame that `source` moved: [`Overlay::glide_hold`] after momentum's,
    /// [`Track::effective_hold`] otherwise (an edge springing back included).
    pub(super) fn hold_after(&self, source: rune::ScrollSource) -> Duration {
        match (source, self.ov.glide_hold) {
            (rune::ScrollSource::Momentum, Some(h)) => h,
            _ => self.effective_hold(),
        }
    }
}

fn secs(s: f32) -> Duration {
    Duration::from_secs_f32(if s.is_finite() { s.max(0.0) } else { 0.0 })
}

impl ScrollBarStyle {
    /// [`Self::scroll_only`], with the pointer anywhere over the shown bar's strip (not only its
    /// thumb) holding it up, widening the thumb and taking the track's hover colour, as AppKit's
    /// overlay scroller does: the pointer alone never brings a hidden bar back.
    pub fn scroll_only_strip(mut self) -> Self {
        self.track.scroll_only = true;
        self.track.ov.strip_holds = true;
        self
    }

    /// Paints the track's colours ([`Self::track`], [`Self::track_hover`]) in the groove the
    /// thumb runs in, as wide as the widest thumb, at the thumb's gap from the edge, with round
    /// ends, rather than over the whole strip (AppKit's overlay scroller under the pointer).
    pub fn track_groove(mut self) -> Self {
        self.track.ov.groove = true;
        self
    }

    /// An overlay bar, shown while scrolling and faded at rest, whatever the system's "Show
    /// scroll bars" preference ([`rune::system_scroll_bars`]).
    pub fn overlay(mut self) -> Self {
        self.track.show = ShowMode::Overlay;
        self
    }

    /// How long the thumb takes to widen under the pointer and narrow again, change colour, and
    /// glide to a new length, in seconds (a critically damped spring of that duration; 0.12 by
    /// default).
    pub fn widen(mut self, secs: f32) -> Self {
        self.track.tint = if secs.is_finite() && secs > 0.0 { Spring::new(secs, 0.0) } else { Spring::NONE };
        self
    }

    /// The thumb's gap from the viewport's edge it runs along, in points (clamped at 0; 2 by
    /// default).
    pub fn edge(mut self, gap: f32) -> Self {
        self.track.edge = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
        self
    }

    /// How long an overlay bar stays up once momentum ends (the content's last move after the
    /// fingers lift), in seconds, before it fades; [`Self::hold`] otherwise. AppKit's overlay
    /// scroller starts to fade about 0.7 s after a flick's content stops moving.
    pub fn hold_after_glide(mut self, s: f32) -> Self {
        self.track.ov.glide_hold = Some(secs(s));
        self
    }

    /// How long an overlay bar stays up once the pointer leaves it, in seconds, before it fades;
    /// [`Self::hold`] otherwise. AppKit's overlay scroller starts to fade 0.8 s after.
    pub fn hold_after_leave(mut self, s: f32) -> Self {
        self.track.ov.leave_hold = Some(secs(s));
        self
    }

    /// The hold counts from a trackpad gesture's last event, the fingers lifting, rather than
    /// from the last frame the content moved: fingers that rest before lifting keep a shown bar
    /// up until they lift, as AppKit's does. (A bar already fading is left to fade.)
    pub fn hold_from_lift(mut self) -> Self {
        self.track.ov.lift_holds = true;
        self
    }

    /// A press on the track pages by the viewport less `less` points (AppKit pages by its height
    /// less 10), rather than by 90% of it, gliding there on `glide` when it isn't
    /// [`Spring::NONE`]. Held, it pages on toward the pointer as before.
    pub fn track_page(mut self, less: f32, glide: Spring) -> Self {
        self.track.ov.page_less = Some(if less.is_finite() { less.max(0.0) } else { 0.0 });
        self.track.ov.page_glide = (glide != Spring::NONE).then_some(glide);
        self
    }

    /// Sizes the thumb in whole points as AppKit's overlay scroller does: its length the
    /// visible share of the track floored to a point, its place rounded to one.
    pub fn whole_points(mut self) -> Self {
        self.track.ov.whole_points = true;
        self
    }

    /// With [`Self::whole_points`], a list stretched past an end shrinks its thumb as AppKit's
    /// knob does: by the share of the viewport the stretch leaves empty (its length the track
    /// times what content still shows over the content's length, floored, never under the least
    /// length), held against the end it is stretched past, while pulled and while it springs back.
    pub fn shrink_past_ends(mut self) -> Self {
        self.track.ov.shrink_past_ends = true;
        self
    }

    /// Insets the track `start` more points at its start and `end` more at its end than
    /// [`Self::track_inset`], as a scroll indicator inset does: the thumb runs, is sized and
    /// shrinks past an end on the track between them, and a press there pages as before (the
    /// page is still the viewport's, which the content scrolls under). For a list under a bar
    /// laid over it, or to keep the thumb clear of a rounded corner.
    pub fn track_ends(mut self, start: f32, end: f32) -> Self {
        let pos = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        self.track.ov.ends = [pos(start), pos(end)];
        self
    }
}
