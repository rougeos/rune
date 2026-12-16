//! Setters for an overlay bar drawn as AppKit's overlay scroller: shown whatever the system
//! preference, held and widened by the pointer anywhere over its strip, its thumb at a chosen gap
//! from the edge, widening at a chosen speed. All opt-in: the presets keep their own values.

use rune::Spring;

use super::style::{ScrollBarStyle, ShowMode};

impl ScrollBarStyle {
    /// [`Self::scroll_only`], with the pointer anywhere over the shown bar's strip (not only its
    /// thumb) holding it up, widening the thumb and taking the track's hover colour, as AppKit's
    /// overlay scroller does: the pointer alone never brings a hidden bar back.
    pub fn scroll_only_strip(mut self) -> Self {
        self.track.scroll_only = true;
        self.track.strip_holds = true;
        self
    }

    /// Paints the track's colours ([`Self::track`], [`Self::track_hover`]) in the groove the
    /// thumb runs in, as wide as the widest thumb, at the thumb's gap from the edge, with round
    /// ends, rather than over the whole strip (AppKit's overlay scroller under the pointer).
    pub fn track_groove(mut self) -> Self {
        self.track.groove = true;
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
}
