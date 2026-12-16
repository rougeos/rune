use std::time::Duration;

use rune::ScrollBars;

use super::*;
use super::tests::{frames, opacity, rect};

/// AppKit's overlay scroller, set up with `overlay`, `scroll_only_strip` and `edge`: a 6 point
/// thumb 3 points from the edge, 11 under the pointer, shown at once by a scroll only.
fn appkit_like(_: &usize, _: &mut rune::Cx<usize>) -> El {
    let style = ScrollBarStyle::neutral(false)
        .overlay()
        .scroll_only_strip()
        .edge(3.0)
        .width(6.0)
        .hover_width(11.0)
        .track_inset(3.0)
        .track_hover(rune::Color::BLACK.alpha(0.05))
        .track_groove()
        .hold(Duration::from_millis(550))
        .fade(rune::Anim::INSTANT, rune::Anim::new(rune::Curve::tween(0.24, rune::Easing::EASE_IN_OUT)));
    col().size(200.0, 100.0).child(
        col()
            .key("scroll")
            .w_full()
            .h(100.0)
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(col().children((0..20).map(|i| el().key(format!("row{i}")).w_full().h(20.0))))
            .scroll_bar_styled(style),
    )
}

#[test]
fn an_overlay_strip_holding_bar_shows_on_scroll_only_and_holds_and_widens_over_its_strip() {
    let mut rt = rune::Runtime::new(0usize, appkit_like, (200.0, 100.0), rune::Env::new(false, 1.0));
    rt.set_live_waker(std::sync::Arc::new(|| {}));
    // `overlay` holds whatever the system preference says.
    rt.set_system_scroll_bars(ScrollBars::Always);
    frames(&mut rt, 2);
    assert_eq!(opacity(&rt, "scroll-bar"), 0.0, "faded at rest even under Always");

    // The pointer at the edge does not bring a hidden bar back.
    rt.pointer_move(196.0, 80.0);
    frames(&mut rt, 30);
    assert_eq!(opacity(&rt, "scroll-bar"), 0.0, "the pointer alone shows nothing");
    rt.pointer_move(100.0, 50.0);
    frames(&mut rt, 2);

    // A scroll shows it at once, the thumb 6 wide and 3 from the edge.
    rt.wheel(100.0, 50.0, -40.0);
    frames(&mut rt, 1);
    assert!(opacity(&rt, "scroll-bar") > 0.99, "shown on the first frame: {}", opacity(&rt, "scroll-bar"));
    let t = rect(&rt, "thumb");
    assert!((t[2] - 6.0).abs() < 0.01 && (200.0 - (t[0] + t[2]) - 3.0).abs() < 0.01, "6 wide, 3 from the edge: {t:?}");

    // The pointer on the strip, away from the thumb: held past the hold, and widened to 11,
    // still 3 from the edge.
    rt.pointer_move(196.0, 95.0);
    frames(&mut rt, 90);
    assert!(opacity(&rt, "scroll-bar") > 0.99, "held while the pointer is on the strip");
    let t = rect(&rt, "thumb");
    assert!((t[2] - 11.0).abs() < 0.05 && (200.0 - (t[0] + t[2]) - 3.0).abs() < 0.05, "11 wide on the strip: {t:?}");
    // The track's colour in the groove: 11 wide, 3 from the edge, the track's length (3 in from
    // each end), not over the whole strip.
    let g = rect(&rt, "track-groove");
    assert!((g[2] - 11.0).abs() < 0.05 && (200.0 - (g[0] + g[2]) - 3.0).abs() < 0.05, "the groove: {g:?}");
    assert!((g[1] - 3.0).abs() < 0.05 && (g[3] - 94.0).abs() < 0.05, "the groove's length: {g:?}");

    // Gone: the hold, then the fade.
    rt.pointer_move(100.0, 50.0);
    frames(&mut rt, 60);
    assert_eq!(opacity(&rt, "scroll-bar"), 0.0, "faded after the pointer leaves");
}

#[test]
fn the_edge_gap_is_two_points_unless_set() {
    let s = ScrollBarStyle::neutral(false);
    assert_eq!(s.track.edge, EDGE);
    assert_eq!(s.edge(3.0).track.edge, 3.0);
    assert_eq!(s.edge(-1.0).track.edge, 0.0);
    assert_eq!(s.edge(f32::NAN).track.edge, 0.0);
}
