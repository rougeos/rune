//! How a text field or selectable text paints its selection
//! ([`El::selection_style`](crate::El::selection_style)): the highlight under the selected text,
//! its corner radius, and the ink the selected glyphs take, while the window is active and while
//! it isn't, as a browser paints `::selection`.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::color::Color;

/// Every selection highlight's corner radius in logical points, as `f32` bits
/// ([`SelectionStyle::set_corner_radius`]).
static CORNER_RADIUS: AtomicU32 = AtomicU32::new(SelectionStyle::DEFAULT_CORNER_RADIUS.to_bits());

/// Selection colours and highlight corner radius: active while the window has focus, inactive
/// while it doesn't. `None` ink keeps the text's own colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionStyle {
    active: Color,
    active_ink: Option<Color>,
    inactive: Color,
    inactive_ink: Option<Color>,
    radius: f32,
}

impl SelectionStyle {
    /// A style that names no radius of its own: it takes the process's
    /// ([`Self::set_corner_radius`]).
    const UNSET_RADIUS: f32 = -1.0;
    /// Upper bound on highlight corner radius in logical points so device-pixel scaling stays finite.
    const MAX_RADIUS: f32 = 1e4;

    /// Chromium's default selection on Windows and Linux in either color scheme: its
    /// `kDefaultActiveSelectionBgColor` (#1967D2) and `kDefaultInactiveSelectionBgColor`
    /// (#C8C8C8) made see-through by `Color::BlendWithWhite` (alpha 0.8, so they look the same
    /// over white), with white text, and #323232 text while the window is inactive.
    pub fn chromium() -> Self {
        let c = |h: &str| crate::color::hex(h).unwrap_or(Color::TRANSPARENT);
        SelectionStyle { active: c("#0041c6cc"), active_ink: Some(Color::WHITE), inactive: c("#bababacc"), inactive_ink: Some(c("#323232")), radius: Self::UNSET_RADIUS }
    }

    /// `highlight` under the selected text, active or not, the text keeping its colours.
    pub const fn new(highlight: Color) -> Self {
        SelectionStyle { active: highlight, active_ink: None, inactive: highlight, inactive_ink: None, radius: Self::UNSET_RADIUS }
    }

    /// The selected glyphs take `ink` while the window is active.
    pub const fn ink(mut self, ink: Color) -> Self {
        self.active_ink = Some(ink);
        self
    }

    /// While the window is inactive, `highlight` under the selected text and `ink`, if any, on it.
    pub const fn inactive(mut self, highlight: Color, ink: Option<Color>) -> Self {
        self.inactive = highlight;
        self.inactive_ink = ink;
        self
    }

    /// Sets the highlight's corner radius in logical points (by default the process's,
    /// [`Self::set_corner_radius`]).
    ///
    /// Non-finite, negative, or `-0.0` values become `+0.0` (square corners). Values larger than
    /// half the highlight's shorter side are capped when painted.
    #[inline]
    pub const fn radius(mut self, radius: f32) -> Self {
        self.radius = if radius.is_finite() && radius > 0.0 {
            if radius > Self::MAX_RADIUS { Self::MAX_RADIUS } else { radius }
        } else {
            0.0
        };
        self
    }

    /// The highlight corner radius in logical points for `style`: its own, else the process's.
    #[inline]
    #[doc(hidden)] pub fn radius_of(style: Option<Self>) -> f32 {
        match style {
            Some(st) if st.radius >= 0.0 => st.radius,
            _ => Self::corner_radius(),
        }
    }

    /// The highlight and ink for a window that is `active`.
    #[doc(hidden)] pub fn pick(&self, active: bool) -> (Color, Option<Color>) {
        if active { (self.active, self.active_ink) } else { (self.inactive, self.inactive_ink) }
    }

    /// Default corner radius of a selection's highlight (`2.0` pt).
    pub const DEFAULT_CORNER_RADIUS: f32 = 2.0;

    /// Sets the corner radius, in logical points, of every selection highlight this process
    /// draws: a text field's, [`El::selectable`](crate::El::selectable) text's, and the outer
    /// corners of a field's selection drawn as one shape
    /// ([`CaretStyle::selection_one_shape`]). `0.0` draws square corners. Negative or
    /// non-finite becomes `0.0`, and it is capped at [`CaretStyle::MAX_RADIUS`]. Set it before
    /// the first frame: a highlight already painted keeps its corners until it repaints.
    pub fn set_corner_radius(pt: f32) {
        let pt = if pt.is_finite() && pt > 0.0 { pt.min(CaretStyle::MAX_RADIUS) } else { 0.0 };
        CORNER_RADIUS.store(pt.to_bits(), Ordering::Relaxed);
    }

    /// Every selection highlight's corner radius in logical points
    /// ([`Self::set_corner_radius`]; default [`Self::DEFAULT_CORNER_RADIUS`]).
    #[inline]
    pub fn corner_radius() -> f32 {
        f32::from_bits(CORNER_RADIUS.load(Ordering::Relaxed))
    }
}

/// Visual shape of a text field's insertion caret ([`CaretStyle::shape`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CaretShape {
    /// Vertical bar at the insertion point (default).
    #[default]
    Bar,
    /// Solid block covering the grapheme cluster after the caret, painted behind the glyph with
    /// contrasting ink (falling back to a default cell width at end of line or in an empty field).
    Block,
    /// Horizontal underline beneath the grapheme cluster after the caret, using
    /// [`CaretStyle::width`] (default `1.5` pt) as its thickness.
    Underline,
}

/// Per-field insertion caret geometry and animation style
/// ([`El::caret_style`](crate::El::caret_style)).
///
/// Defaults match Rune's built-in caret (`width: 1.5` pt, `inset: 0.0` pt, `radius: 0.0` pt,
/// `pulse: None`, `cycle: None`, i.e. standard on/off blinking, and `extent: None`, i.e. 80% of
/// the line box). Non-finite or out-of-range values are clamped via [`Self::sanitized`] when
/// applied to an element.
///
/// ```
/// use std::time::Duration;
/// use rune::{CaretShape, CaretStyle};
///
/// let pill = CaretStyle::new()
///     .width(2.5)
///     .inset(1.5)
///     .radius(1.25)
///     .pulse(Duration::from_millis(1200));
/// assert_eq!(pill.width, 2.5);
/// assert_eq!(pill.shape, CaretShape::Bar);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct CaretStyle {
    /// Caret width in logical points (default: `1.5` pt; clamped to `0.5..=64.0` pt). Also sets
    /// the line thickness for [`CaretShape::Underline`].
    pub width: f32,
    /// Additional vertical inset in logical points from both top and bottom of the caret
    /// (default: `0.0`, preserving the built-in 10% top/bottom line-box margin).
    pub inset: f32,
    /// Corner radius in logical points (e.g. `width * 0.5` for pill caps; default: `0.0`).
    pub radius: f32,
    /// Optional smooth pulse full-cycle period. When `Some`, opacity eases smoothly with a cosine
    /// curve instead of hard on/off blinking (clamped to `100 ms..=120 s`; zero disables pulse).
    pub pulse: Option<std::time::Duration>,
    /// Caret shape (default: [`CaretShape::Bar`]).
    pub shape: CaretShape,
    /// Optional glyph ink override for the character covered by [`CaretShape::Block`]. When `None`,
    /// black or white is chosen automatically from the caret colour's relative luminance.
    pub ink: Option<Color>,
    /// Optional blink cycle with fades ([`CaretCycle`]): solid, fade out, hidden, fade in, each
    /// with its own duration, the fades drawn in discrete steps. Used in place of the platform's
    /// on/off periods while the platform allows blinking; ignored while [`Self::pulse`] is set.
    pub cycle: Option<CaretCycle>,
    /// Share of the line box the caret spans before [`Self::inset`] (default `None`: `0.8`, the
    /// built-in 10% top and bottom margin; `1.0` spans the whole line box). Clamped to `0.05..=1.0`.
    pub extent: Option<f32>,
    /// The field's selection over several lines is one shape, as AppKit draws it in a text view:
    /// a line the selection runs past the end of is highlighted to the text's edge on the side
    /// it ends (the right for a left-to-right paragraph, the left for a right-to-left one), each
    /// line after the first from the edge it starts on, so a whole line or a blank one spans the
    /// width; the last stops at its last selected character. Only the shape's outer corners are
    /// rounded ([`SelectionStyle::corner_radius`]); the joins between lines are square. A selection within one line is unchanged
    /// (default `false`: each line's selected boxes, each rounded). Applies to fields and
    /// editable text the renderer lays out.
    pub selection_one_shape: bool,
}

/// A caret blink cycle with fades ([`CaretStyle::cycle`]). After any activity (focus, typing, a
/// caret move) the caret is solid for `fade_in + on`; then it repeats fade out, hidden, fade in,
/// solid. A fade changes opacity linearly in `steps` equal steps, each held until the next (a
/// fade out shows `1, (n-1)/n, …, 1/n`, a fade in `0, 1/n, …, (n-1)/n`), so the caret wakes the
/// window once per step and never animates continuously. Durations are kept in whole
/// milliseconds up to 60 s; `steps` is at least 1.
///
/// ```
/// use std::time::Duration;
/// use rune::CaretCycle;
///
/// let ms = Duration::from_millis;
/// let cycle = CaretCycle::new(ms(500), ms(150), ms(200), ms(150), 4);
/// assert_eq!(cycle.period(), ms(1000));
/// assert_eq!(cycle.steps(), 4);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaretCycle {
    on_ms: u16,
    fade_out_ms: u16,
    off_ms: u16,
    fade_in_ms: u16,
    steps: u8,
}

impl CaretCycle {
    /// Longest duration of one phase (`60` s).
    pub const MAX_PHASE: std::time::Duration = std::time::Duration::from_secs(60);

    /// A cycle of `on` (solid), `fade_out`, `off` (hidden) and `fade_in`, the fades in `steps`
    /// steps. Each phase is rounded to whole milliseconds and capped at [`Self::MAX_PHASE`];
    /// `steps` below 1 becomes 1. A cycle with no hidden time and no fades never blinks.
    pub fn new(
        on: std::time::Duration,
        fade_out: std::time::Duration,
        off: std::time::Duration,
        fade_in: std::time::Duration,
        steps: u8,
    ) -> Self {
        let ms = |d: std::time::Duration| d.min(Self::MAX_PHASE).as_secs_f64().mul_add(1000.0, 0.5) as u16;
        Self { on_ms: ms(on), fade_out_ms: ms(fade_out), off_ms: ms(off), fade_in_ms: ms(fade_in), steps: steps.max(1) }
    }

    /// Solid time per cycle.
    pub fn on(self) -> std::time::Duration {
        std::time::Duration::from_millis(u64::from(self.on_ms))
    }

    /// Fade-out time per cycle.
    pub fn fade_out(self) -> std::time::Duration {
        std::time::Duration::from_millis(u64::from(self.fade_out_ms))
    }

    /// Hidden time per cycle.
    pub fn off(self) -> std::time::Duration {
        std::time::Duration::from_millis(u64::from(self.off_ms))
    }

    /// Fade-in time per cycle.
    pub fn fade_in(self) -> std::time::Duration {
        std::time::Duration::from_millis(u64::from(self.fade_in_ms))
    }

    /// Steps per fade.
    pub fn steps(self) -> u8 {
        self.steps
    }

    /// The whole cycle: `on + fade_out + off + fade_in`.
    pub fn period(self) -> std::time::Duration {
        self.on() + self.fade_out() + self.off() + self.fade_in()
    }

    /// Phase lengths in seconds: `(on, fade_out, off, fade_in)`.
    #[doc(hidden)] pub fn secs(self) -> (f64, f64, f64, f64) {
        let s = |v: u16| f64::from(v) / 1000.0;
        (s(self.on_ms), s(self.fade_out_ms), s(self.off_ms), s(self.fade_in_ms))
    }
}

impl Default for CaretStyle {
    #[inline]
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl CaretStyle {
    /// Default insertion caret width in logical points (`1.5` pt).
    pub const DEFAULT_WIDTH: f32 = 1.5;
    /// Minimum sanitized caret width in logical points (`0.5` pt).
    pub const MIN_WIDTH: f32 = 0.5;
    /// Maximum sanitized caret width in logical points (`64.0` pt).
    pub const MAX_WIDTH: f32 = 64.0;
    /// Maximum sanitized vertical inset in logical points (`1024.0` pt; further clamped per line height).
    pub const MAX_INSET: f32 = 1024.0;
    /// Maximum sanitized corner radius in logical points (`64.0` pt; further capped at half the shorter edge).
    pub const MAX_RADIUS: f32 = 64.0;
    /// Minimum sanitized smooth pulse period (`100` ms).
    pub const MIN_PULSE: std::time::Duration = std::time::Duration::from_millis(100);
    /// Maximum sanitized smooth pulse period (`120` s).
    pub const MAX_PULSE: std::time::Duration = std::time::Duration::from_secs(120);
    /// Default caret style matching Rune's built-in 1.5 pt sharp blinking caret.
    pub const DEFAULT: Self = Self {
        width: Self::DEFAULT_WIDTH,
        inset: 0.0,
        radius: 0.0,
        pulse: None,
        shape: CaretShape::Bar,
        ink: None,
        cycle: None,
        extent: None,
        selection_one_shape: false,
    };

    /// Creates the default caret style (`width: 1.5`, `inset: 0.0`, `radius: 0.0`, `pulse: None`).
    #[inline]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// Sets the caret width in logical points.
    #[inline]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Sets the additional vertical inset in logical points from both top and bottom of the caret.
    #[inline]
    pub const fn inset(mut self, inset: f32) -> Self {
        self.inset = inset;
        self
    }

    /// Sets the corner radius in logical points (e.g. `width * 0.5` for pill caps).
    #[inline]
    pub const fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// Enables smooth cosine opacity pulsing with full-cycle `period`.
    #[inline]
    pub const fn pulse(mut self, period: std::time::Duration) -> Self {
        self.pulse = Some(period);
        self
    }

    /// Blinks with `cycle` (fades in steps) in place of the platform's on/off periods.
    #[inline]
    pub const fn cycle(mut self, cycle: CaretCycle) -> Self {
        self.cycle = Some(cycle);
        self
    }

    /// Spans `share` of the line box before the inset (`1.0`: the whole line box).
    #[inline]
    pub const fn extent(mut self, share: f32) -> Self {
        self.extent = Some(share);
        self
    }

    /// Draws the field's selection over several lines as one shape, to the text's edges, with
    /// square joins ([`Self::selection_one_shape`]).
    #[inline]
    pub const fn selection_one_shape(mut self) -> Self {
        self.selection_one_shape = true;
        self
    }

    /// Sets the optional smooth pulse period (`None` uses standard on/off blinking).
    #[inline]
    pub const fn with_pulse(mut self, period: Option<std::time::Duration>) -> Self {
        self.pulse = period;
        self
    }

    /// Sets the caret shape ([`CaretShape::Bar`], [`CaretShape::Block`], or
    /// [`CaretShape::Underline`]).
    #[inline]
    pub const fn shape(mut self, shape: CaretShape) -> Self {
        self.shape = shape;
        self
    }

    /// Overrides the glyph ink colour drawn over a [`CaretShape::Block`] caret.
    #[inline]
    pub const fn ink(mut self, ink: Color) -> Self {
        self.ink = Some(ink);
        self
    }

    /// Sets the optional glyph ink colour override for [`CaretShape::Block`] (`None` picks black or
    /// white automatically from the caret colour's luminance).
    #[inline]
    pub const fn with_ink(mut self, ink: Option<Color>) -> Self {
        self.ink = ink;
        self
    }

    /// Resolves the glyph ink colour drawn inside a [`CaretShape::Block`] caret of `caret_color`.
    #[inline]
    pub fn block_ink(self, caret_color: Color) -> Color {
        self.ink.unwrap_or_else(|| {
            if caret_color.luminance() > 0.179 {
                Color::BLACK
            } else {
                Color::WHITE
            }
        })
    }

    /// Returns a copy with non-finite or out-of-range values clamped to safe bounds:
    /// - `width`: `0.5..=64.0` pt (non-finite falls back to `1.5` pt).
    /// - `inset`: `0.0..=1024.0` pt (negative, `-0.0`, or non-finite becomes `0.0`).
    /// - `radius`: `0.0..=64.0` pt (negative, `-0.0`, or non-finite becomes `0.0`).
    /// - `pulse`: zero becomes `None`; positive durations clamp to `100 ms..=120 s`.
    /// - `extent`: `0.05..=1.0` (non-finite becomes `None`).
    #[inline]
    pub fn sanitized(self) -> Self {
        let clean_nonneg = |v: f32, max: f32| {
            if !v.is_finite() || v <= 0.0 {
                0.0
            } else {
                v.min(max)
            }
        };
        let width = if self.width.is_finite() {
            self.width.clamp(Self::MIN_WIDTH, Self::MAX_WIDTH)
        } else {
            Self::DEFAULT_WIDTH
        };
        let inset = clean_nonneg(self.inset, Self::MAX_INSET);
        let radius = clean_nonneg(self.radius, Self::MAX_RADIUS);
        let pulse = self.pulse.and_then(|d| {
            if d.is_zero() {
                None
            } else {
                Some(d.clamp(Self::MIN_PULSE, Self::MAX_PULSE))
            }
        });
        let extent = self.extent.filter(|e| e.is_finite()).map(|e| e.clamp(0.05, 1.0));
        Self { width, inset, radius, pulse, cycle: self.cycle, extent, shape: self.shape, ink: self.ink, selection_one_shape: self.selection_one_shape }
    }

    /// Whether every field matches [`Self::DEFAULT`] bit-for-bit.
    #[inline]
    pub fn is_default(self) -> bool {
        self.bits() == Self::DEFAULT.bits()
    }

    #[inline]
    #[doc(hidden)] pub fn bits(self) -> (u32, u32, u32, Option<std::time::Duration>, CaretShape, Option<[u32; 4]>, Option<CaretCycle>, Option<u32>, bool) {
        (self.width.to_bits(), self.inset.to_bits(), self.radius.to_bits(), self.pulse, self.shape, self.ink.map(|c| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]), self.cycle, self.extent.map(f32::to_bits), self.selection_one_shape)
    }
}
