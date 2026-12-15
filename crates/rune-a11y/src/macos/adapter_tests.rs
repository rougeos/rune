//! Main-thread AppKit tests for macOS [`Adapter`] and [`SubclassingAdapter`] lifecycle
//! transitions, context retirement guards, and defensive `tree: None` handling.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::c_void;
use std::rc::Rc;

use objc2::rc::{Retained, autoreleasepool};
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::NSView;
use objc2_foundation::{NSArray, NSObject, NSRect};

use crate::{
    ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Role, TreeId, TreeInfo,
    TreeUpdate, UpdateKind,
};

use super::super::context::with_destroy_hook;
use super::super::subclass::{
    InternalNotificationGuard, SubclassingAdapter, in_internal_notification_for_test,
    state_is_unborrowed_for_test,
};

const CHILD_ENV: &str = "RUNE_A11Y_APPKIT_CHILD";

type MainThreadTest = (&'static str, fn(MainThreadMarker));

const MAIN_THREAD_TESTS: &[MainThreadTest] = &[
    (
        concat!(
            module_path!(),
            "::placeholder_promotion_focused_retires_outside_borrow_and_under_guard"
        ),
        placeholder_promotion_focused_on_main,
    ),
    (
        concat!(
            module_path!(),
            "::placeholder_promotion_unfocused_and_deactivate_retire_under_guard"
        ),
        placeholder_promotion_unfocused_on_main,
    ),
];

fn matches_test_name(registered: &str, name: &str) -> bool {
    registered == name
        || registered.strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::")) == Some(name)
}

extern "C" fn run_main_thread_child() {
    let Some(name) = std::env::var_os(CHILD_ENV) else { return };
    let name = name.to_string_lossy();
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(&(_, body)) = MAIN_THREAD_TESTS
        .iter()
        .find(|(registered, _)| matches_test_name(registered, &name))
    else {
        return;
    };
    let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        autoreleasepool(|_| body(mtm));
    }))
    .is_ok();
    std::process::exit(if passed { 0 } else { 1 });
}

// SAFETY: Mach-O `__DATA,__mod_init_func` holds C-ABI function pointers invoked by dyld on the
// process's real main thread before `main`.
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static RUN_MAIN_THREAD_CHILD: extern "C" fn() = run_main_thread_child;

fn on_main() {
    let name = std::thread::current()
        .name()
        .map(str::to_owned)
        .expect("a main-thread test must run on a named test thread");
    if let Some(mtm) = MainThreadMarker::new() {
        let &(_, body) = MAIN_THREAD_TESTS
            .iter()
            .find(|(registered, _)| matches_test_name(registered, &name))
            .unwrap_or_else(|| panic!("{name}: no main-thread body registered"));
        autoreleasepool(|_| body(mtm));
        return;
    }
    assert!(
        std::env::var_os(CHILD_ENV).is_none(),
        "{name}: still off the main thread in child re-run"
    );
    let exe = std::env::current_exe().expect("current test binary path");
    let status = std::process::Command::new(exe)
        .args(["--exact", &name, "--test-threads=1", "--nocapture"])
        .env(CHILD_ENV, &name)
        .status()
        .expect("re-run test binary on real main thread");
    assert!(status.success(), "{name}: main-thread run failed ({status})");
}

struct DeferActivation;
impl ActivationHandler for DeferActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        None
    }
}

struct NoopActions;
impl ActionHandler for NoopActions {
    fn do_action(&mut self, _request: ActionRequest) {}
}

fn active_two_button_update() -> TreeUpdate {
    let mut root = Node::new(Role::GenericContainer);
    root.set_children(vec![NodeId(1), NodeId(2)]);
    TreeUpdate {
        nodes: vec![
            (NodeId(0), root),
            (NodeId(1), Node::new(Role::Button)),
            (NodeId(2), Node::new(Role::Button)),
        ],
        tree: Some(TreeInfo::new(NodeId(0))),
        tree_id: TreeId::ROOT,
        focus: NodeId(1),
        kind: UpdateKind::Full,
    }
}

fn run_placeholder_promotion(mtm: MainThreadMarker, focus_before_promote: bool) {
    let view = NSView::initWithFrame(mtm.alloc(), NSRect::ZERO);
    let view_ptr = Retained::as_ptr(&view) as *mut c_void;
    // SAFETY: `view` is a real main-thread `NSView` retained for the full lifetime of `adapter`.
    let mut adapter = unsafe { SubclassingAdapter::new(view_ptr, DeferActivation, NoopActions) };
    assert!(adapter.activate_placeholder());

    if focus_before_promote {
        let focus_ev = adapter.update_view_focus_state(true);
        assert!(focus_ev.is_none());
    }

    // Seed a placeholder `PlatformNode` without recording an external AX query timestamp.
    {
        let _guard = InternalNotificationGuard::enter();
        // SAFETY: `view` is a live main-thread `NSView` subclassed by `adapter`.
        let kids: Option<Retained<NSArray<NSObject>>> =
            unsafe { msg_send![&*view, accessibilityChildren] };
        assert_eq!(kids.map(|a| a.len()), Some(1));
    }
    assert!(adapter.last_ax_query_elapsed().is_none());
    assert!(!in_internal_notification_for_test());

    // Defensive `tree: None` delta while in `Placeholder` must not panic or retire it.
    let no_tree = adapter.update_if_active(|| TreeUpdate {
        nodes: vec![],
        tree: None,
        tree_id: TreeId::ROOT,
        focus: NodeId(0),
        kind: UpdateKind::Delta,
    });
    assert!(no_tree.is_none());

    let obs = Rc::new(Cell::new((0usize, false, false, 0usize)));
    let (v_hook, obs_c) = (view.clone(), Rc::clone(&obs));
    let promoted = with_destroy_hook(
        move || {
            // SAFETY: re-entrant `accessibilityChildren` on the live main-thread `NSView`.
            let kids: Option<Retained<NSArray<NSObject>>> =
                unsafe { msg_send![&*v_hook, accessibilityChildren] };
            obs_c.set((
                obs_c.get().0 + 1,
                in_internal_notification_for_test(),
                state_is_unborrowed_for_test(&v_hook),
                kids.map_or(0, |a| a.len()),
            ));
        },
        || adapter.update_if_active(active_two_button_update),
    );
    assert_eq!(promoted.is_some(), focus_before_promote);
    drop(promoted);
    assert_eq!(obs.get(), (1, true, true, 2));
    assert!(adapter.last_ax_query_elapsed().is_none());
    assert!(!in_internal_notification_for_test());

    // Verify deactivation also drops the active context under `InternalNotificationGuard`.
    let deact_obs = Rc::new(Cell::new((0usize, true)));
    let deact_c = Rc::clone(&deact_obs);
    let was_active = with_destroy_hook(
        move || {
            let (count, all_guarded) = deact_c.get();
            deact_c.set((count + 1, all_guarded && in_internal_notification_for_test()));
        },
        || adapter.deactivate(),
    );
    assert!(was_active);
    assert_eq!(deact_obs.get(), (2, true));
    assert!(!in_internal_notification_for_test());
    drop(adapter);
}

#[test]
fn placeholder_promotion_focused_retires_outside_borrow_and_under_guard() {
    on_main();
}

fn placeholder_promotion_focused_on_main(mtm: MainThreadMarker) {
    run_placeholder_promotion(mtm, true);
}

#[test]
fn placeholder_promotion_unfocused_and_deactivate_retire_under_guard() {
    on_main();
}

fn placeholder_promotion_unfocused_on_main(mtm: MainThreadMarker) {
    run_placeholder_promotion(mtm, false);
}
