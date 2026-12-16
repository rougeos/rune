//! `App::presence_opt_in`: an element that sets no transition appears whole and leaves at once in
//! an animated commit, the elements Rune builds itself included; one that sets a transition keeps
//! it.
use super::*;
use crate::Color;
use rune_motion::Transition;

#[derive(Default)]
struct App {
    open: bool,
}

fn view(s: &App, _: &mut Cx<App>) -> El {
    let mut root = col().key("root").size(300.0, 200.0);
    if s.open {
        root = root
            .child(el().key("plain").size(100.0, 20.0).fill(Color::WHITE))
            .child(el().key("faded").size(100.0, 20.0).fill(Color::WHITE).transition(Transition::opacity()));
        // A scroll area as the scroll bar wraps one: the viewport's transition moves to the
        // wrapper Rune builds, and the viewport is left with none.
        let vp = col()
            .key("vp")
            .scroll(crate::ScrollSpec::default())
            .size(100.0, 40.0)
            .transition(Transition::none())
            .child(el().key("inside").size(100.0, 80.0).fill(Color::WHITE));
        let (_, _, outer, vp) = vp.wrap_scroll_area(("presence_opt_in", 1, 1));
        root = root.child(outer.child(vp));
    }
    root
}

fn opacity_of(rt: &Runtime<App>, key: &str) -> Option<f32> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.opacity * e.layer_opacity)
}

fn opened(opt_in: bool) -> Runtime<App> {
    let mut rt = Runtime::new(App::default(), view, (300.0, 200.0), Env::new(true, 1.0));
    rt.core_mut().motion.set_presence_opt_in(opt_in);
    rt.frame(0.0);
    rt.update(|s, tx| {
        tx.animated();
        s.open = true;
    });
    rt.frame(1.0 / 120.0);
    rt
}

#[test]
fn unset_transitions_neither_fade_in_nor_out_when_presence_is_opt_in() {
    // Off (the default), every element without a transition fades in, the viewport too.
    let rt = opened(false);
    assert!(opacity_of(&rt, "plain").unwrap() < 0.5, "control: the default fade plays");
    assert!(opacity_of(&rt, "vp").unwrap() < 0.5, "control: the wrapped viewport fades");

    let mut rt = opened(true);
    assert_eq!(opacity_of(&rt, "plain"), Some(1.0), "a plain element mounts whole");
    assert_eq!(opacity_of(&rt, "vp"), Some(1.0), "so does the viewport Rune left without a transition");
    assert_eq!(opacity_of(&rt, "inside"), Some(1.0), "and what it holds");
    assert!(opacity_of(&rt, "faded").unwrap() < 0.5, "an element that asks for a fade still fades");

    rt.update(|s, tx| {
        tx.animated();
        s.open = false;
    });
    rt.frame(2.0 / 120.0);
    assert_eq!(opacity_of(&rt, "plain"), None, "a plain element is gone at once");
    assert!(opacity_of(&rt, "faded").is_some_and(|o| o < 1.0), "one that asks for a fade fades out");
}

/// Mounted in an instant commit (the resting fast path, which keeps no transition of its own),
/// then removed in an animated one.
fn closed_after_instant_open(opt_in: bool) -> Runtime<App> {
    let mut rt = Runtime::new(App::default(), view, (300.0, 200.0), Env::new(true, 1.0));
    rt.core_mut().motion.set_presence_opt_in(opt_in);
    rt.frame(0.0);
    rt.update(|s, tx| {
        tx.instant();
        s.open = true;
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(opacity_of(&rt, "plain"), Some(1.0));
    rt.update(|s, tx| {
        tx.animated();
        s.open = false;
    });
    rt.frame(2.0 / 120.0);
    rt
}

#[test]
fn an_element_mounted_at_rest_leaves_at_once_when_presence_is_opt_in() {
    let rt = closed_after_instant_open(false);
    assert!(opacity_of(&rt, "plain").is_some_and(|o| o < 1.0), "control: the default fade out plays");
    let rt = closed_after_instant_open(true);
    assert_eq!(opacity_of(&rt, "plain"), None, "gone at once");
}
