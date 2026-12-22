use super::{is_pill_end, pill_end_radius, pill_end_shape, sd_pill_end};
use crate::{pack_clip_radii, unpack_clip_radii};

#[test]
fn round_trips_run_and_exponent_to_their_steps() {
    for (run, n) in [(1.0, 2.0), (1.25, 2.5), (1.5, 3.0), (2.0, 4.0), (4.0, 8.0)] {
        let r = pill_end_radius(run, n);
        assert!(is_pill_end(r), "{run} {n}");
        assert!(r < 0.0 && r.is_finite());
        let (run2, n2) = pill_end_shape(r);
        assert!((run2 - run).abs() <= 1.5 / 2047.0 * 3.0, "{run} {run2}");
        assert!((n2 - n).abs() <= 1.5 / 4095.0 * 6.0, "{n} {n2}");
    }
}

#[test]
fn no_real_radius_is_a_pill_end() {
    for r in [0.0f32, -0.0, 1.0, -1.0, -22.0, -1.0e6, -1.0e8, 1.0e9, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(!is_pill_end(r), "{r}");
    }
}

#[test]
fn a_uniform_clip_keeps_the_tag_whole() {
    let r = pill_end_radius(1.25, 2.5);
    let w = pack_clip_radii([0.0, 0.0, 232.0, 44.0], [r; 4]);
    assert_eq!(w, r.to_bits());
    assert_eq!(unpack_clip_radii(w), [r; 4]);
}

#[test]
fn the_end_meets_the_box_at_its_tip_and_edges() {
    let r = pill_end_radius(1.25, 2.5);
    let half = [116.0, 22.0];
    // The tip and the long edges lie on the outline; the middle is inside.
    assert!(sd_pill_end([116.0, 0.0], half, r).abs() < 1e-3);
    assert!(sd_pill_end([0.0, 22.0], half, r).abs() < 1e-3);
    assert!(sd_pill_end([0.0, 0.0], half, r) < -10.0);
    // The end leaves the long edge 1.25 times the half height in from the tip: half a point in
    // from the edge, the straight part is inside and the end's last stretch is outside.
    assert!((sd_pill_end([116.0 - 28.0, 21.5], half, r) + 0.5).abs() < 1e-3);
    assert!(sd_pill_end([116.0 - 8.0, 21.5], half, r) > 0.0);
    // A tall box swaps the axes.
    assert!((sd_pill_end([0.0, 116.0], [22.0, 116.0], r)).abs() < 1e-3);
}
