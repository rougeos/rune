use std::time::Duration;

use rune::{ScrollBars, ScrollSource};

use super::*;
use super::tests::{frames, opacity, top};
use super::visibility::{BarState, Event, Glide, Phase, step};

/// AppKit's overlay scroller with every opt-in: a 200 point list of 40 rows of 20.
fn appkit(_: &usize, _: &mut rune::Cx<usize>) -> El {
    let style = ScrollBarStyle::neutral(false)
        .overlay()
        .scroll_only_strip()
        .edge(3.0)
        .width(6.0)
        .hover_width(11.0)
        .track_inset(3.0)
        .hold(Duration::from_millis(550))
        .hold_from_lift()
        .hold_after_glide(0.7)
        .hold_after_leave(0.8)
        .track_page(10.0, rune::Spring::new(0.16, 0.0))
        .whole_points()
        .fade(rune::Anim::INSTANT, rune::Anim::new(rune::Curve::tween(0.24, rune::Easing::EASE_IN_OUT)));
    col().size(200.0, 200.0).child(
        col()
            .key("list")
            .w_full()
            .h(200.0)
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(col().children((0..40).map(|i| el().key(format!("row{i}")).w_full().h(20.0))))
            .scroll_bar_styled(style),
    )
}

fn runtime() -> rune::Runtime<usize> {
    let mut rt = rune::Runtime::new(0usize, appkit, (200.0, 200.0), rune::Env::new(false, 1.0));
    rt.set_live_waker(std::sync::Arc::new(|| {}));
    rt.set_system_scroll_bars(ScrollBars::Always);
    rt.check_live_only(false);
    frames(&mut rt, 2);
    rt
}

/// Frames for about `secs` at 60 a second.
fn wait(rt: &mut rune::Runtime<usize>, secs: f64) {
    frames(rt, (secs * 60.0).round() as usize);
}

#[test]
fn a_track_click_pages_by_the_viewport_less_ten_gliding_there() {
    let mut rt = runtime();
    // Shown by a scroll first: a hidden overlay bar passes presses through.
    rt.wheel(100.0, 100.0, -10.0);
    wait(&mut rt, 0.2);
    let from = top(&rt);
    rt.pointer_move(196.0, 190.0);
    rt.pointer_down(196.0, 190.0);
    frames(&mut rt, 1);
    rt.pointer_up(196.0, 190.0);
    frames(&mut rt, 2);
    let mid = top(&rt);
    assert!(mid < from && mid > from - 190.0, "gliding, not landed at once: {from} then {mid}");
    wait(&mut rt, 0.5);
    assert!((top(&rt) - (from - 190.0)).abs() < 0.5, "a page of 200 less 10: {from} to {}", top(&rt));
}

#[test]
fn the_hold_counts_from_the_fingers_lifting() {
    let mut rt = runtime();
    rt.wheel_began();
    rt.wheel(100.0, 100.0, -40.0);
    wait(&mut rt, 0.4);
    // The fingers rest, then lift: no move, one event.
    rt.wheel_ended();
    wait(&mut rt, 0.45);
    assert!(opacity(&rt, "scroll-bar") > 0.99, "held 0.55 s from the lift, not the move");
    wait(&mut rt, 0.6);
    assert_eq!(opacity(&rt, "scroll-bar"), 0.0, "then faded");
}

#[test]
fn the_pointer_leaving_holds_the_bar_for_its_own_time() {
    let mut rt = runtime();
    rt.wheel(100.0, 100.0, -40.0);
    frames(&mut rt, 2);
    rt.pointer_move(196.0, 150.0);
    wait(&mut rt, 1.0);
    rt.pointer_move(100.0, 100.0);
    wait(&mut rt, 0.7);
    assert!(opacity(&rt, "scroll-bar") > 0.99, "held 0.8 s after the pointer leaves, not 0.55");
    wait(&mut rt, 0.5);
    assert_eq!(opacity(&rt, "scroll-bar"), 0.0, "then faded");
}

#[test]
fn momentum_takes_the_glide_hold_and_everything_else_the_hold() {
    let t = ScrollBarStyle::neutral(false).hold(Duration::from_millis(550)).hold_after_glide(0.7).track;
    assert!((t.hold_after(ScrollSource::Momentum).as_secs_f64() - 0.7).abs() < 1e-6);
    for s in [ScrollSource::Direct, ScrollSource::EdgeReturn, ScrollSource::Programmatic, ScrollSource::None] {
        assert_eq!(t.hold_after(s), Duration::from_millis(550), "{s:?}");
    }
    let plain = ScrollBarStyle::neutral(false).hold(Duration::from_millis(550)).track;
    assert_eq!(plain.hold_after(ScrollSource::Momentum), Duration::from_millis(550), "off unless set");
    assert_eq!(plain.ov, super::overlay::Overlay::NONE);
}

#[test]
fn a_lift_restarts_only_a_hold_still_running() {
    let pulsing = |hold_until: f64| BarState::Overlay { phase: Phase::Pulsing { hold_until, until: hold_until + 0.24 }, glide: Glide::Idle };
    let lift = Event::Lift { now: 0.5, hold: Duration::from_millis(550), fade_tail: 0.24 };
    let mut s = pulsing(0.6);
    assert_eq!(step(&mut s, lift).into_iter().count(), 1);
    assert_eq!(s, pulsing(1.05), "held from the lift");
    let mut fading = pulsing(0.4);
    assert_eq!(step(&mut fading, lift).into_iter().count(), 0);
    assert_eq!(fading, pulsing(0.4), "a bar already fading is left to fade");
}

#[test]
fn whole_points_floor_the_length_and_round_the_place() {
    // AppKit's knob on a 600 point list of 8,400: the share of a 594 point track is 42.43.
    let t = ScrollBarStyle::neutral(false).whole_points().track;
    let at = |offset: f32| {
        let mut p = rune::ScrollPos::default();
        (p.offset, p.max, p.viewport, p.drawn) = ([0.0, offset], [0.0, 7800.0], [400.0, 600.0], [400.0, 600.0]);
        p
    };
    assert_eq!(t.thumb_at(at(0.0), 594.0, 26.0), (0.0, 42.0));
    assert_eq!(t.thumb_at(at(500.0), 594.0, 26.0), (35.0, 42.0), "552 * 500 / 7800 = 35.4");
    assert_eq!(t.thumb_at(at(7800.0), 594.0, 26.0), (552.0, 42.0));
    assert!((t.offset_at_thumb(at(0.0), 594.0, 276.0, 26.0) - 3900.0).abs() < 0.01, "the inverse");
    // Off by default: the exact share.
    let exact = ScrollBarStyle::neutral(false).track;
    assert!((exact.thumb_at(at(0.0), 594.0, 26.0).1 - 594.0 * 600.0 / 8400.0).abs() < 1e-3);
}

#[test]
fn stretched_past_an_end_the_thumb_shrinks_pinned_to_that_end() {
    // AppKit's knob, measured on a 600 point list (track 586.5): 728 of content stretched 60 at
    // the top is 435 long at the top; 12,012 stretched 84 at the bottom stops at the least, 26.
    let t = ScrollBarStyle::neutral(false).whole_points().shrink_past_ends().track;
    let at = |offset: f32, content: f32| {
        let mut p = rune::ScrollPos::default();
        (p.offset, p.max, p.viewport, p.drawn) = ([0.0, offset], [0.0, content - 600.0], [400.0, 600.0], [400.0, 600.0]);
        p
    };
    assert_eq!(t.thumb_at(at(0.0, 728.0), 586.5, 26.0), (0.0, 483.0));
    assert_eq!(t.thumb_at(at(-60.0, 728.0), 586.5, 26.0), (0.0, 435.0));
    assert_eq!(t.thumb_at(at(128.0 + 83.0, 728.0), 586.5, 26.0), (586.5 - 416.0, 416.0));
    assert_eq!(t.thumb_at(at(11412.0 + 84.0, 12012.0), 586.5, 26.0), (586.5 - 26.0, 26.0));
    // Without it, the thumb keeps its length past an end.
    let keep = ScrollBarStyle::neutral(false).whole_points().track;
    assert_eq!(keep.thumb_at(at(-60.0, 728.0), 586.5, 26.0), (0.0, 483.0));
}

#[test]
fn track_ends_inset_the_track_at_each_end_and_keep_the_page() {
    // A 600 point list of 8,400 under a 52 point bar, clearing 7.5 at its rounded bottom.
    let t = ScrollBarStyle::neutral(false).whole_points().shrink_past_ends().track_inset(3.0).track_ends(52.0, 7.5).track;
    let mut at = rune::ScrollPos::default();
    (at.offset, at.max, at.viewport, at.drawn) = ([0.0, 0.0], [0.0, 7800.0], [400.0, 600.0], [400.0, 600.0]);
    let (len, shows) = super::bar::track_len_with(at, &t, 0.0);
    assert!(shows);
    assert_eq!(len, 600.0 - 52.0 - 7.5 - 6.0);
    assert_eq!(t.start(), 52.0);
    // The thumb sized on the inset track; stretched past the end it stays on it.
    assert_eq!(t.thumb_at(at, len, 26.0), (0.0, (len * 600.0 / 8400.0 + 1e-3).floor()));
    at.offset[1] = 7800.0 + 100.0;
    let (top, l) = t.thumb_at(at, len, 26.0);
    assert_eq!(top + l, len, "pinned to the inset end");
    // Off by default.
    assert_eq!(ScrollBarStyle::neutral(false).track.start(), 0.0);
}
