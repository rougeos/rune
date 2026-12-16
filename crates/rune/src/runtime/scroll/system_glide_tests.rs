use super::*;

const ID: NodeId = NodeId(7);

fn lifted() -> SystemGlide {
    let mut s = SystemGlide::Idle;
    let fx = step(&mut s, Event::Lift { id: ID, horizontal: false, at: 1.0, overscrolled: false });
    assert!(fx.into_iter().next().is_none());
    s
}

fn effects(s: &mut SystemGlide, e: Event) -> Vec<Effect> {
    step(s, e).into_iter().collect()
}

#[test]
fn momentum_moves_point_for_point_in_bounds() {
    let mut s = lifted();
    assert_eq!(
        effects(&mut s, Event::Delta { delta: 10.0, at: 1.008, room: 500.0 }),
        vec![Effect::Start { id: ID, horizontal: false }, Effect::Move { id: ID, travel: 10.0 }]
    );
    assert_eq!(effects(&mut s, Event::Delta { delta: 9.0, at: 1.016, room: 490.0 }), vec![Effect::Move { id: ID, travel: 19.0 }]);
    assert_eq!(effects(&mut s, Event::End), vec![Effect::Release { id: ID, horizontal: false, velocity: 0.0 }]);
    assert_eq!(s, SystemGlide::Idle);
}

#[test]
fn reaching_an_end_leaves_at_the_glides_speed_and_ignores_the_rest() {
    let mut s = lifted();
    let mut t = 1.0;
    for _ in 0..5 {
        t += 1.0 / 120.0;
        step(&mut s, Event::Delta { delta: 10.0, at: t, room: 1000.0 });
    }
    t += 1.0 / 120.0;
    let fx = effects(&mut s, Event::Delta { delta: 10.0, at: t, room: 4.0 });
    assert_eq!(fx[0], Effect::Move { id: ID, travel: 54.0 });
    let Effect::Release { velocity, .. } = fx[1] else { panic!("{fx:?}") };
    assert!((velocity - 1200.0).abs() < 60.0, "{velocity}");
    assert_eq!(s, SystemGlide::Spent);
    assert!(effects(&mut s, Event::Delta { delta: 9.0, at: t + 0.008, room: 0.0 }).is_empty());
    assert!(effects(&mut s, Event::End).is_empty());
}

#[test]
fn a_lift_past_an_end_ignores_the_momentum() {
    let mut s = SystemGlide::Idle;
    step(&mut s, Event::Lift { id: ID, horizontal: false, at: 1.0, overscrolled: true });
    assert!(effects(&mut s, Event::Delta { delta: 10.0, at: 1.01, room: 0.0 }).is_empty());
}

#[test]
fn fingers_down_stop_the_glide() {
    let mut s = lifted();
    step(&mut s, Event::Delta { delta: -10.0, at: 1.01, room: 100.0 });
    assert_eq!(effects(&mut s, Event::Touch), vec![Effect::Release { id: ID, horizontal: false, velocity: 0.0 }]);
    assert!(effects(&mut s, Event::Delta { delta: -10.0, at: 1.02, room: 100.0 }).is_empty());
}
