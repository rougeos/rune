use crate::{Cx, El, Env, GesturePhase, Runtime, ScrollSpec, WheelEvent, col, el};

const DT: f64 = 1.0 / 60.0;

fn offset<S: 'static>(rt: &Runtime<S>, key: &str) -> f64 {
    let id = rt.tree.nodes.iter().find(|n| n.key.as_deref() == Some(key)).expect("missing scroll node").id;
    rt.scroll.scrolls[&id].offset
}

fn settle<S: 'static>(rt: &mut Runtime<S>) {
    for _ in 0..240 {
        if !rt.frame(DT) {
            return;
        }
    }
    panic!("never settled");
}

fn pull<S: 'static>(rt: &mut Runtime<S>, dy: f32, at: (f32, f32)) {
    rt.wheel_event(WheelEvent::new(0.0, dy).at(at.0, at.1).phase(GesturePhase::Began).precise(true));
    rt.frame(DT);
}

fn lift<S: 'static>(rt: &mut Runtime<S>, at: (f32, f32)) {
    rt.wheel_event(WheelEvent::new(0.0, 0.0).at(at.0, at.1).phase(GesturePhase::Ended).precise(true));
}

/// A 300 point list of 100 points of content, bouncing when `on`.
fn short(on: &bool, _: &mut Cx<bool>) -> El {
    col().size(300.0, 300.0).child(
        col().key("list").size(300.0, 300.0).scroll(ScrollSpec::default()).always_bounce_y(*on).child(el().w_full().h(100.0)),
    )
}

#[test]
fn a_short_list_that_always_bounces_stretches_both_ways_and_returns_and_one_that_does_not_stays() {
    let mut rt = Runtime::new(true, short, (300.0, 300.0), Env::new(true, 1.0));
    rt.set_trackpad_momentum(true);
    rt.frame(0.0);
    pull(&mut rt, 100.0, (150.0, 150.0));
    assert!(offset(&rt, "list") < -20.0, "pulled down past the top: {}", offset(&rt, "list"));
    lift(&mut rt, (150.0, 150.0));
    settle(&mut rt);
    assert_eq!(offset(&rt, "list"), 0.0);
    pull(&mut rt, -100.0, (150.0, 150.0));
    assert!(offset(&rt, "list") > 20.0, "pushed up past the end: {}", offset(&rt, "list"));
    lift(&mut rt, (150.0, 150.0));
    settle(&mut rt);
    assert_eq!(offset(&rt, "list"), 0.0);
    // A wheel notch moves nothing.
    rt.wheel_event(WheelEvent::new(0.0, -40.0).at(150.0, 150.0));
    rt.frame(DT);
    assert_eq!(offset(&rt, "list"), 0.0);

    let mut off = Runtime::new(false, short, (300.0, 300.0), Env::new(true, 1.0));
    off.set_trackpad_momentum(true);
    off.frame(0.0);
    pull(&mut off, 100.0, (150.0, 150.0));
    assert_eq!(offset(&off, "list"), 0.0, "off by default: nothing moves");
}

/// A short list that bounces when `on`, inside a list that scrolls.
fn nested(on: &bool, _: &mut Cx<bool>) -> El {
    col().size(300.0, 300.0).child(
        col()
            .key("outer")
            .size(300.0, 300.0)
            .scroll(ScrollSpec::default())
            .child(
                col().key("inner").size(300.0, 200.0).scroll(ScrollSpec::default()).always_bounce_y(*on).child(el().w_full().h(50.0)),
            )
            .child(el().w_full().h(1000.0)),
    )
}

#[test]
fn a_short_inner_list_that_always_bounces_takes_the_drag_from_the_list_around_it() {
    let mut rt = Runtime::new(true, nested, (300.0, 300.0), Env::new(true, 1.0));
    rt.set_trackpad_momentum(true);
    rt.frame(0.0);
    pull(&mut rt, -60.0, (150.0, 100.0));
    assert!(offset(&rt, "inner") > 10.0, "the inner list stretches: {}", offset(&rt, "inner"));
    assert_eq!(offset(&rt, "outer"), 0.0);
    lift(&mut rt, (150.0, 100.0));
    settle(&mut rt);
    assert_eq!(offset(&rt, "inner"), 0.0);

    let mut off = Runtime::new(false, nested, (300.0, 300.0), Env::new(true, 1.0));
    off.set_trackpad_momentum(true);
    off.frame(0.0);
    pull(&mut off, -60.0, (150.0, 100.0));
    assert_eq!(offset(&off, "inner"), 0.0);
    assert!(offset(&off, "outer") > 10.0, "without it the drag scrolls the outer list: {}", offset(&off, "outer"));
}
