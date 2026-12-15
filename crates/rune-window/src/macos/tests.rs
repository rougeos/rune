//! Unit tests for macOS state machines, keycode/modifier translation, geometry, and gestures.

use objc2_app_kit::{NSEventModifierFlags, NSEventPhase, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::app::{device_events_allowed, should_activate_window_on_launch};
use super::keyboard::{
    code_to_key, code_to_location, extra_function_key_to_code, modifiers_from_flags,
};
use super::fullscreen::{
    FullscreenHideAction, FullscreenHideEvent, FullscreenHideState,
    clamped_frame_preserving_top_left,
};
use super::gestures::{
    CursorRectKind, PHASE_BEGAN, PHASE_CANCELLED, PHASE_CHANGED, PHASE_ENDED, PHASE_MAY_BEGIN,
    PHASE_NONE, PHASE_STATIONARY, cursor_rect_action, cursor_rect_inset_flags,
    mouse_moved_tracking_options, physical_position_key, scroll_wheel_phase,
    should_emit_synthetic_mouse_motion, swipe_button,
};
use super::view_ime::{
    ImeState, InputContextAction, InsertTextAction, LazyInputContext, MacosIme, MouseDownAction,
    byte_of, utf16_of,
};
use crate::dpi::PhysicalPosition;
use crate::event::{DeviceEvents, MouseButton, TouchPhase};
use crate::keyboard::{
    Key, KeyCode, KeyLocation, ModifiersKeyState, ModifiersState, NamedKey, PhysicalKey,
};

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

#[test]
fn fullscreen_hide_windowed_and_simple_order_out_immediately() {
    let mut state = FullscreenHideState::default();
    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: false,
            simple_fullscreen: false,
        }),
        FullscreenHideAction::OrderOut,
    );
    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: false,
            simple_fullscreen: true,
        }),
        FullscreenHideAction::OrderOut,
    );
}

#[test]
fn fullscreen_hide_exits_space_before_ordering_out() {
    let mut state = FullscreenHideState::Windowed;
    assert_eq!(state.step(FullscreenHideEvent::WillEnterFullScreen), FullscreenHideAction::None);
    assert_eq!(state.step(FullscreenHideEvent::DidEnterFullScreen), FullscreenHideAction::None);
    assert_eq!(state, FullscreenHideState::FullScreen);

    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: true,
            simple_fullscreen: false,
        }),
        FullscreenHideAction::ExitFullScreen,
    );
    assert_eq!(state, FullscreenHideState::Exiting { hide_after: true });

    // Idempotent repeated hide during exit.
    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: true,
            simple_fullscreen: false,
        }),
        FullscreenHideAction::None,
    );
    assert_eq!(state.step(FullscreenHideEvent::DidExitFullScreen), FullscreenHideAction::OrderOut);
    assert_eq!(state, FullscreenHideState::Windowed);
}

#[test]
fn fullscreen_hide_show_cancels_pending_hide() {
    let mut state = FullscreenHideState::FullScreen;
    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: true,
            simple_fullscreen: false,
        }),
        FullscreenHideAction::ExitFullScreen,
    );
    assert_eq!(state.step(FullscreenHideEvent::Show), FullscreenHideAction::None);
    assert_eq!(state.step(FullscreenHideEvent::DidExitFullScreen), FullscreenHideAction::None);
    assert_eq!(state, FullscreenHideState::Windowed);
}

#[test]
fn fullscreen_hide_failure_falls_back_without_wedging() {
    let mut state = FullscreenHideState::FullScreen;
    assert_eq!(
        state.step(FullscreenHideEvent::Hide {
            style_mask_fullscreen: true,
            simple_fullscreen: false,
        }),
        FullscreenHideAction::ExitFullScreen,
    );
    assert_eq!(
        state.step(FullscreenHideEvent::DidFailToExitFullScreen),
        FullscreenHideAction::OrderOut,
    );
    assert_eq!(
        state.step(FullscreenHideEvent::DidFailToExitFullScreen),
        FullscreenHideAction::None,
    );
}

#[test]
fn macos_ime_state_machine_handles_commit_direct_and_mouse_down() {
    let mut ime = MacosIme::default();
    assert!(!ime.is_enabled());
    assert!(ime.should_emit_key_up());

    // Direct insert outside keyDown (Emoji & Symbols picker / dictation).
    assert_eq!(ime.insert_text(false, "🎉"), InsertTextAction::CommitDirect);

    // Preedit then commit inside keyDown.
    let old = ime.begin_key_down();
    assert!(ime.set_marked_text(true));
    assert_eq!(ime.state(), ImeState::Preedit);
    assert!(!ime.finish_key_down(old));

    let old = ime.begin_key_down();
    assert_eq!(ime.insert_text(true, "日本"), InsertTextAction::CommitMarked);
    assert!(!ime.finish_key_down(old));
    assert_eq!(ime.state(), ImeState::Ground);

    // Mouse-down flush with active marked text.
    let old = ime.begin_key_down();
    assert!(!ime.set_marked_text(true));
    assert!(!ime.finish_key_down(old));
    assert!(ime.begin_mouse_down(true));
    assert_eq!(ime.finish_mouse_down(true, "ni"), MouseDownAction::ClearAndCommit);
    assert_eq!(ime.state(), ImeState::Ground);
}

#[test]
fn macos_ime_do_command_by_selector_records_non_noop_commands() {
    let mut ime = MacosIme::default();
    let old = ime.begin_key_down();
    assert!(ime.do_command_by_selector(false, false));
    assert!(!ime.do_command_by_selector(false, true));
    assert!(ime.finish_key_down(old));
}

#[test]
fn lazy_input_context_defers_creation_until_ime_allowed() {
    let mut ctx = LazyInputContext::default();
    assert!(!ctx.is_created());
    assert!(!ctx.should_expose(false, false));
    assert!(ctx.should_expose(true, false));
    assert!(ctx.should_expose(false, true));
    assert_eq!(ctx.on_ime_allowed_changed(false, true), InputContextAction::None);
    assert_eq!(ctx.on_ime_allowed_changed(true, false), InputContextAction::None);
    assert_eq!(ctx.on_ime_allowed_changed(true, true), InputContextAction::Activate);
    ctx.mark_created();
    assert_eq!(ctx.on_ime_allowed_changed(false, true), InputContextAction::DeactivateIfCurrent);
}

#[test]
fn swipe_button_maps_horizontal_discrete_and_ended_swipes() {
    assert_eq!(swipe_button(1.0, 0.0, PHASE_NONE), Some(MouseButton::Back));
    assert_eq!(swipe_button(-1.0, 0.0, PHASE_NONE), Some(MouseButton::Forward));
    assert_eq!(swipe_button(1.0, 0.0, PHASE_ENDED), Some(MouseButton::Back));
    assert_eq!(swipe_button(-1.0, 0.0, PHASE_ENDED), Some(MouseButton::Forward));
    for phase in [PHASE_MAY_BEGIN, PHASE_BEGAN, PHASE_STATIONARY, PHASE_CHANGED, PHASE_CANCELLED] {
        assert_eq!(swipe_button(1.0, 0.0, phase), None);
    }
    assert_eq!(swipe_button(0.0, 1.0, PHASE_NONE), None);
    assert_eq!(swipe_button(1.0, 1.0, PHASE_NONE), None);
    assert_eq!(swipe_button(f64::NAN, 0.0, PHASE_NONE), None);
}

#[test]
fn cursor_rect_inset_and_visibility_rules() {
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    assert_eq!(cursor_rect_action(true, true, bounds, true, true), None);
    assert_eq!(
        cursor_rect_action(false, true, bounds, true, true),
        Some((CursorRectKind::Invisible, bounds)),
    );
    assert_eq!(
        cursor_rect_action(true, false, bounds, true, false),
        Some((CursorRectKind::Custom, rect(4.0, 0.0, 792.0, 596.0))),
    );
    assert_eq!(
        cursor_rect_action(true, false, bounds, true, true),
        Some((CursorRectKind::Custom, rect(4.0, 4.0, 792.0, 592.0))),
    );
    assert_eq!(cursor_rect_action(true, false, rect(0.0, 0.0, 8.0, 100.0), true, true), None);

    let titled_resizable = NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable;
    assert_eq!(cursor_rect_inset_flags(titled_resizable), (true, false));
    assert_eq!(
        cursor_rect_inset_flags(titled_resizable | NSWindowStyleMask::FullSizeContentView),
        (true, true),
    );
    assert_eq!(
        cursor_rect_inset_flags(titled_resizable | NSWindowStyleMask::FullScreen),
        (false, false),
    );
}

#[test]
fn scroll_wheel_phase_and_synthetic_motion_dedup() {
    assert_eq!(scroll_wheel_phase(NSEventPhase::None, NSEventPhase::Began), TouchPhase::Started);
    assert_eq!(
        scroll_wheel_phase(NSEventPhase::None, NSEventPhase::Cancelled),
        TouchPhase::Cancelled
    );
    assert_eq!(
        scroll_wheel_phase(NSEventPhase::Cancelled, NSEventPhase::Ended),
        TouchPhase::Cancelled
    );

    let p0 = PhysicalPosition::new(100.0, 200.0);
    let p1 = PhysicalPosition::new(101.0, 200.0);
    assert!(should_emit_synthetic_mouse_motion(None, p0));
    assert!(!should_emit_synthetic_mouse_motion(Some(physical_position_key(p0)), p0));
    assert!(should_emit_synthetic_mouse_motion(Some(physical_position_key(p0)), p1));

    let opts = mouse_moved_tracking_options();
    assert!(opts.contains(objc2_app_kit::NSTrackingAreaOptions::MouseMoved));
    assert!(opts.contains(objc2_app_kit::NSTrackingAreaOptions::ActiveAlways));
    assert!(opts.contains(objc2_app_kit::NSTrackingAreaOptions::InVisibleRect));
}

#[test]
fn clamped_frame_preserves_top_left_corner() {
    let frame = rect(100.0, 200.0, 500.0, 400.0);
    let clamped = clamped_frame_preserving_top_left(
        frame,
        NSSize::new(500.0, 372.0),
        NSSize::new(600.0, 472.0),
        NSSize::new(600.0, 500.0),
    )
    .expect("clamped size differs");
    assert_eq!(clamped.origin.x, 100.0);
    assert_eq!(clamped.origin.y + clamped.size.height, frame.origin.y + frame.size.height);
    assert_eq!(
        clamped_frame_preserving_top_left(
            frame,
            NSSize::new(500.0, 372.0),
            NSSize::new(500.0, 372.0),
            NSSize::new(500.0, 400.0),
        ),
        None
    );
}

#[test]
fn keyboard_modifier_and_utf16_conversions() {
    let mods = modifiers_from_flags(
        NSEventModifierFlags::Shift
            | NSEventModifierFlags::Command
            | NSEventModifierFlags::CapsLock
            | NSEventModifierFlags(0x0000_0002)
            | NSEventModifierFlags(0x0000_0008),
    );
    assert!(mods.state().contains(ModifiersState::SHIFT | ModifiersState::SUPER | ModifiersState::CAPS_LOCK));
    assert_eq!(mods.lshift_state(), ModifiersKeyState::Pressed);
    assert_eq!(mods.lsuper_state(), ModifiersKeyState::Pressed);
    assert_eq!(mods.rshift_state(), ModifiersKeyState::Unknown);

    assert_eq!(code_to_key(PhysicalKey::Code(KeyCode::Enter), 0x24), Key::Named(NamedKey::Enter));
    assert_eq!(code_to_location(PhysicalKey::Code(KeyCode::SuperLeft)), KeyLocation::Left);
    assert_eq!(code_to_location(PhysicalKey::Code(KeyCode::NumpadEnter)), KeyLocation::Numpad);
    assert_eq!(extra_function_key_to_code(0, "\u{f718}"), PhysicalKey::Code(KeyCode::F21));

    let s = "a🎉b";
    assert_eq!(utf16_of(s, 0), 0);
    assert_eq!(utf16_of(s, 1), 1);
    assert_eq!(utf16_of(s, 5), 3);
    assert_eq!(byte_of(s, 0), 0);
    assert_eq!(byte_of(s, 1), 1);
    assert_eq!(byte_of(s, 3), 5);
}

#[test]
fn device_events_and_activation_hack_gating() {
    assert!(!device_events_allowed(DeviceEvents::Never, || panic!("must not query")));
    assert!(device_events_allowed(DeviceEvents::Always, || panic!("must not query")));
    assert!(device_events_allowed(DeviceEvents::WhenFocused, || true));
    assert!(!device_events_allowed(DeviceEvents::WhenFocused, || false));

    assert!(should_activate_window_on_launch(true, false, true, true));
    assert!(!should_activate_window_on_launch(true, true, true, true));
    assert!(!should_activate_window_on_launch(false, false, true, true));
    assert!(!should_activate_window_on_launch(true, false, false, true));
    assert!(!should_activate_window_on_launch(true, false, true, false));
}
#[test]
fn event_loop_singleton_guard_rejects_second_creation() {
    use std::sync::atomic::AtomicBool;
    use super::event_loop::try_claim_event_loop;
    use crate::event_loop::EventLoopError;

    let slot = AtomicBool::new(false);
    assert!(try_claim_event_loop(&slot).is_ok());
    let err = try_claim_event_loop(&slot).unwrap_err();
    assert!(matches!(err, EventLoopError::RecreationAttempt));
}

#[test]
fn ime_utf16_of_clamps_mid_char_and_oob_byte_offsets_without_panicking() {
    let text = "a🎉日本語";
    // Mid-surrogate-pair UTF-8 byte indices inside '🎉' (bytes 1..5) clamp down safely.
    assert_eq!(utf16_of(text, 2), 1);
    assert_eq!(utf16_of(text, 3), 1);
    assert_eq!(utf16_of(text, 4), 1);
    assert_eq!(utf16_of(text, 5), 3);
    // Mid-char byte indices inside '日' (bytes 5..8) clamp down safely.
    assert_eq!(utf16_of(text, 6), 3);
    assert_eq!(utf16_of(text, 7), 3);
    assert_eq!(utf16_of(text, 8), 4);
    // Out-of-bounds offset clamps to end.
    assert_eq!(utf16_of(text, 999), text.encode_utf16().count());

    // Round-trip via MacosImeDocument with intentionally invalid mid-char byte boundaries.
    let doc = crate::platform::macos::MacosImeDocument {
        text: text.to_owned(),
        selection: 2..7,
        start_offset: 10,
    };
    let start = utf16_of(&doc.text, doc.selection.start);
    let end = utf16_of(&doc.text, doc.selection.end);
    assert!(start <= end);
}

#[test]
fn direct_commit_rules_distinguish_ime_substitution_from_raw_keys() {
    use super::hooks::{
        ActiveDirectKeyDown, NX_DEVICELALTKEYMASK, NX_DEVICERALTKEYMASK, option_as_alt_matches,
        should_direct_commit,
    };
    use crate::platform::macos::OptionAsAlt;

    let comma = ActiveDirectKeyDown {
        chars: Some(",".into()),
        chars_ignoring_mods: Some(",".into()),
        ctrl: false,
        cmd: false,
        alt: false,
        option_as_alt: false,
        commit: None,
    };
    assert!(should_direct_commit(&comma, false, "，"));
    assert!(!should_direct_commit(&comma, false, ","));
    assert!(!should_direct_commit(&comma, true, "，"));
    assert!(!should_direct_commit(&comma, false, "
"));

    let alt_shortcut = ActiveDirectKeyDown {
        chars: Some("å".into()),
        chars_ignoring_mods: Some("a".into()),
        ctrl: false,
        cmd: false,
        alt: true,
        option_as_alt: true,
        commit: None,
    };
    assert!(!should_direct_commit(&alt_shortcut, false, "å"));

    assert!(!option_as_alt_matches(OptionAsAlt::None, true, NX_DEVICELALTKEYMASK));
    assert!(option_as_alt_matches(OptionAsAlt::OnlyLeft, true, NX_DEVICELALTKEYMASK));
    assert!(!option_as_alt_matches(OptionAsAlt::OnlyLeft, true, NX_DEVICERALTKEYMASK));
    assert!(option_as_alt_matches(OptionAsAlt::OnlyRight, true, NX_DEVICERALTKEYMASK));
    assert!(option_as_alt_matches(OptionAsAlt::Both, true, 0));
    assert!(!option_as_alt_matches(OptionAsAlt::Both, false, NX_DEVICELALTKEYMASK));
}

#[test]
fn standard_menu_selector_table_matches_eight_edit_and_window_actions() {
    use objc2::sel;
    use super::hooks::is_standard_menu_selector;

    for s in [
        sel!(undo:),
        sel!(redo:),
        sel!(cut:),
        sel!(copy:),
        sel!(paste:),
        sel!(selectAll:),
        sel!(performMiniaturize:),
        sel!(performClose:),
    ] {
        assert!(is_standard_menu_selector(s));
    }
    assert!(!is_standard_menu_selector(sel!(performZoom:)));
    assert!(!is_standard_menu_selector(sel!(keyDown:)));
}

#[test]
#[allow(unsafe_code)]
fn continue_user_activity_selector_uses_typed_objc_block_encoding() {
    use std::ffi::CStr;
    use objc2::{ClassType, sel};
    use super::app::RuneApplicationDelegate;

    let method = RuneApplicationDelegate::class()
        .instance_method(sel!(application:continueUserActivity:restorationHandler:))
        .expect("RuneApplicationDelegate must declare continueUserActivity:");
    // SAFETY: `method` is a live Objective-C `Method` on `RuneApplicationDelegate`;
    // `method_getTypeEncoding` returns a process-lifetime NUL-terminated C string.
    let raw = unsafe { objc2::ffi::method_getTypeEncoding(method) };
    assert!(!raw.is_null(), "method_getTypeEncoding must be non-null");
    // SAFETY: Verified non-null NUL-terminated static type-encoding string from the Obj-C runtime.
    let encoding = unsafe { CStr::from_ptr(raw) }.to_str().expect("valid UTF-8 ObjC type encoding");
    let expected = if cfg!(target_arch = "aarch64") { "B@:@@@?" } else { "c@:@@@?" };
    assert_eq!(
        encoding, expected,
        "restorationHandler parameter must encode as ObjC block (@?), not raw pointer (^v)",
    );
}

#[test]
fn deferred_keyboard_metadata_queue_preserves_fifo_order_without_overwriting() {
    use super::hooks::{KeyEventMetadata, KeyMetadataQueue};

    let mut q = KeyMetadataQueue::default();
    q.push_deferred(KeyEventMetadata {
        key_commands: vec!["moveLeft:".into()],
        direct_commit: Some("，".into()),
    });
    q.push_deferred(KeyEventMetadata {
        key_commands: vec!["moveRight:".into()],
        direct_commit: None,
    });

    let prev1 = q.activate_deferred();
    assert_eq!(q.take_key_commands(), vec!["moveLeft:".to_owned()]);
    assert_eq!(q.take_direct_commit().as_deref(), Some("，"));
    q.restore(prev1);

    let prev2 = q.activate_deferred();
    assert_eq!(q.take_key_commands(), vec!["moveRight:".to_owned()]);
    assert_eq!(q.take_direct_commit(), None);
    q.restore(prev2);

    // Immediate nested dispatch restores outer active metadata cleanly.
    let outer = q.activate_immediate(KeyEventMetadata {
        key_commands: vec!["outer:".into()],
        direct_commit: None,
    });
    let inner = q.activate_immediate(KeyEventMetadata {
        key_commands: vec!["inner:".into()],
        direct_commit: Some("。".into()),
    });
    assert_eq!(q.take_key_commands(), vec!["inner:".to_owned()]);
    assert_eq!(q.take_direct_commit().as_deref(), Some("。"));
    q.restore(inner);
    assert_eq!(q.take_key_commands(), vec!["outer:".to_owned()]);
    q.restore(outer);
}

#[test]
fn fullscreen_retry_generation_cancels_when_hidden_closing_or_superseded() {
    use super::fullscreen::should_retry_initial_fullscreen;

    assert!(should_retry_initial_fullscreen(3, 3, Some(3), true, true, false, false, false));
    // Superseded generation or cleared pending token cancels retry.
    assert!(!should_retry_initial_fullscreen(4, 3, Some(3), true, true, false, false, false));
    assert!(!should_retry_initial_fullscreen(3, 3, Some(4), true, true, false, false, false));
    assert!(!should_retry_initial_fullscreen(3, 3, None, true, true, false, false, false));
    // Hidden, closing, already fullscreen, or mid-transition cancels retry.
    assert!(!should_retry_initial_fullscreen(3, 3, Some(3), false, true, false, false, false));
    assert!(!should_retry_initial_fullscreen(3, 3, Some(3), true, false, false, false, false));
    assert!(!should_retry_initial_fullscreen(3, 3, Some(3), true, true, true, false, false));
    assert!(!should_retry_initial_fullscreen(3, 3, Some(3), true, true, false, true, false));
    assert!(!should_retry_initial_fullscreen(3, 3, Some(3), true, true, false, false, true));
}

#[test]
fn event_loop_proxy_send_sync_requires_send_payload() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<crate::event_loop::EventLoopProxy<u32>>();
    assert_send_sync::<super::event_loop::MacOsProxy<u32>>();
}

#[test]
fn fullscreen_target_window_level_maps_exclusive_borderless_and_windowed() {
    use objc2_app_kit::NSWindowLevel;
    use objc2_core_graphics::{kCGFloatingWindowLevel, kCGNormalWindowLevel};

    use super::fullscreen::{fullscreen_target_window_level, rects_approx_eq, window_level_to_ns};
    use crate::dpi::PhysicalSize;
    use crate::monitor::{
        MonitorHandle, MonitorInfo, MonitorNativeId, VideoModeHandle, VideoModeInfo,
    };
    use crate::window::{Fullscreen, WindowLevel};

    let monitor = MonitorHandle::new(MonitorInfo {
        name: Some("Test Display".into()),
        size: PhysicalSize::new(1920, 1080),
        position: PhysicalPosition::new(0, 0),
        scale_factor: 2.0,
        refresh_rate_millihertz: Some(60_000),
        native_id: MonitorNativeId::MacOS { display_id: 1 },
        video_modes: vec![],
    });
    let mode = VideoModeHandle::new(
        monitor.clone(),
        VideoModeInfo {
            size: PhysicalSize::new(1920, 1080),
            bit_depth: 32,
            refresh_rate_millihertz: 60_000,
        },
    );
    let exclusive = Fullscreen::Exclusive(mode);
    let borderless_some = Fullscreen::Borderless(Some(monitor));
    let borderless_none = Fullscreen::Borderless(None);

    let normal = kCGNormalWindowLevel as NSWindowLevel;
    let floating = kCGFloatingWindowLevel as NSWindowLevel;
    let below = (kCGNormalWindowLevel - 1) as NSWindowLevel;
    let shielding: NSWindowLevel = 1_000;

    assert_eq!(window_level_to_ns(WindowLevel::Normal), normal);
    assert_eq!(window_level_to_ns(WindowLevel::AlwaysOnTop), floating);
    assert_eq!(window_level_to_ns(WindowLevel::AlwaysOnBottom), below);

    for base in [WindowLevel::AlwaysOnBottom, WindowLevel::Normal, WindowLevel::AlwaysOnTop] {
        assert_eq!(fullscreen_target_window_level(Some(&exclusive), base, shielding), shielding + 1);
        assert_eq!(fullscreen_target_window_level(Some(&borderless_some), base, shielding), normal);
        assert_eq!(fullscreen_target_window_level(Some(&borderless_none), base, shielding), normal);
        assert_eq!(fullscreen_target_window_level(None, base, shielding), window_level_to_ns(base));
    }

    let base_rect = rect(10.0, 20.0, 800.0, 600.0);
    assert!(rects_approx_eq(base_rect, rect(10.4, 19.6, 800.4, 599.6)));
    assert!(!rects_approx_eq(base_rect, rect(10.5, 20.0, 800.0, 600.0)));
    assert!(!rects_approx_eq(base_rect, rect(10.0, 20.5, 800.0, 600.0)));
    assert!(!rects_approx_eq(base_rect, rect(10.0, 20.0, 800.5, 600.0)));
    assert!(!rects_approx_eq(base_rect, rect(10.0, 20.0, 800.0, 600.5)));
}

#[test]
fn exclusive_to_borderless_presentation_options_never_apply_windowed_opts() {
    use objc2_app_kit::NSApplicationPresentationOptions;

    use super::fullscreen::borderless_presentation_options_from_exclusive;

    let default_borderless = NSApplicationPresentationOptions::FullScreen
        | NSApplicationPresentationOptions::AutoHideDock
        | NSApplicationPresentationOptions::AutoHideMenuBar;
    let game_borderless = NSApplicationPresentationOptions::FullScreen
        | NSApplicationPresentationOptions::HideDock
        | NSApplicationPresentationOptions::HideMenuBar;

    // No saved options or windowed options saved during direct None -> Exclusive
    // must fall back to fullscreen-compatible borderless options.
    assert_eq!(borderless_presentation_options_from_exclusive(None, false), default_borderless);
    assert_eq!(borderless_presentation_options_from_exclusive(None, true), game_borderless);
    assert_eq!(
        borderless_presentation_options_from_exclusive(
            Some(NSApplicationPresentationOptions::Default),
            false,
        ),
        default_borderless,
    );
    assert_eq!(
        borderless_presentation_options_from_exclusive(
            Some(NSApplicationPresentationOptions::Default),
            true,
        ),
        game_borderless,
    );

    // Fullscreen options saved during Borderless -> Exclusive are preserved verbatim.
    let saved_fs = NSApplicationPresentationOptions::FullScreen
        | NSApplicationPresentationOptions::AutoHideMenuBar;
    assert_eq!(borderless_presentation_options_from_exclusive(Some(saved_fs), false), saved_fs);
    assert_eq!(borderless_presentation_options_from_exclusive(Some(saved_fs), true), saved_fs);
}

const APPKIT_CHILD_ENV: &str = "RUNE_WINDOW_APPKIT_CHILD";

type MainThreadTest = (&'static str, fn(objc2::MainThreadMarker));

const MAIN_THREAD_TESTS: &[MainThreadTest] = &[
    (
        concat!(module_path!(), "::simple_fullscreen_preserves_outer_frame_and_content_rect_across_cycles"),
        simple_fullscreen_preserves_outer_frame_and_content_rect_across_cycles_on_main,
    ),
    (
        concat!(module_path!(), "::non_resizable_fullsize_is_zoomed_and_set_style_mask_preserve_responder"),
        non_resizable_fullsize_is_zoomed_and_set_style_mask_preserve_responder_on_main,
    ),
    (
        concat!(module_path!(), "::exclusive_fullscreen_preserves_shield_level_and_restores_window_level"),
        exclusive_fullscreen_preserves_shield_level_and_restores_window_level_on_main,
    ),
];

fn test_key_matches(key: &str, name: &str) -> bool {
    key == name || key.strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::")) == Some(name)
}

#[allow(unsafe_code)]
extern "C" fn run_appkit_child() {
    let Some(name) = rune_core::env::var_os(APPKIT_CHILD_ENV) else {
        return;
    };
    let name = name.to_string_lossy();
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let Some((_, body)) = MAIN_THREAD_TESTS.iter().find(|(k, _)| test_key_matches(k, &name)) else {
        return;
    };
    let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        objc2::rc::autoreleasepool(|_| body(mtm));
    }))
    .is_ok();
    std::process::exit(if passed { 0 } else { 1 });
}

#[allow(unsafe_code)]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static RUN_APPKIT_CHILD: extern "C" fn() = run_appkit_child;

fn run_on_appkit_main() {
    let name = std::thread::current()
        .name()
        .map(str::to_owned)
        .expect("main-thread test must run on a named test thread");
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let (_, body) = MAIN_THREAD_TESTS
            .iter()
            .find(|(k, _)| test_key_matches(k, &name))
            .unwrap_or_else(|| panic!("{name}: missing main-thread test body"));
        objc2::rc::autoreleasepool(|_| body(mtm));
        return;
    }
    assert!(
        rune_core::env::var_os(APPKIT_CHILD_ENV).is_none(),
        "{name}: still off main thread in AppKit child re-run",
    );
    let exe = std::env::current_exe().expect("current test binary path");
    let status = std::process::Command::new(exe)
        .args(["--exact", &name, "--test-threads=1", "--nocapture"])
        .env(APPKIT_CHILD_ENV, &name)
        .status()
        .expect("spawn main-thread AppKit test child");
    assert!(status.success(), "{name}: main-thread AppKit run failed ({status})");
}

struct TestWindowGuard {
    delegate: objc2::rc::Retained<super::window_delegate::RuneWindowDelegate>,
    _app_delegate: objc2::rc::Retained<super::app::RuneApplicationDelegate>,
}

impl TestWindowGuard {
    fn new(mtm: objc2::MainThreadMarker, attrs: crate::window::WindowAttributes) -> Self {
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Accessory);
        let app_delegate = super::app::RuneApplicationDelegate::new(
            mtm,
            None,
            false,
            false,
            false,
            std::rc::Rc::new(super::event_loop::PanicInfo::default()),
        );
        let delegate = super::window_delegate::RuneWindowDelegate::new(&app_delegate, attrs, mtm)
            .expect("create RuneWindowDelegate for test");
        Self { delegate, _app_delegate: app_delegate }
    }
}

impl Drop for TestWindowGuard {
    fn drop(&mut self) {
        self.delegate.window().close();
    }
}

#[allow(unsafe_code)]
mod test_views {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSResponder, NSView};
    use objc2_foundation::{NSObject, NSRect};

    define_class!(
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "RuneWindowTestFocusableChildView"]
        #[ivars = ()]
        pub(super) struct TestFocusableChildView;

        impl TestFocusableChildView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                true
            }
        }
    );

    impl TestFocusableChildView {
        pub(super) fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            // SAFETY: Designated `NSView::initWithFrame:` on a freshly allocated
            // `TestFocusableChildView` on the AppKit main thread.
            unsafe { msg_send![super(mtm.alloc::<Self>().set_ivars(())), initWithFrame: frame] }
        }
    }
}

#[test]
fn simple_fullscreen_preserves_outer_frame_and_content_rect_across_cycles() {
    run_on_appkit_main();
}

fn simple_fullscreen_preserves_outer_frame_and_content_rect_across_cycles_on_main(
    mtm: objc2::MainThreadMarker,
) {
    use objc2_app_kit::NSScreen;

    use super::fullscreen::rects_approx_eq;
    use crate::dpi::{LogicalSize, Size};
    use crate::window::WindowAttributes;

    let mut attrs = WindowAttributes::default();
    attrs.visible = false;
    attrs.decorations = true;
    attrs.resizable = true;
    attrs.inner_size = Some(Size::Logical(LogicalSize::new(500.0, 360.0)));

    let guard = TestWindowGuard::new(mtm, attrs);
    let delegate = &guard.delegate;
    if delegate.window().screen().or_else(|| NSScreen::mainScreen(mtm)).is_none() {
        return;
    }

    let orig_mask = delegate.window().styleMask();
    let orig_frame = delegate.window().frame();
    let orig_content = delegate.window().contentRectForFrameRect(orig_frame);
    assert!(
        orig_frame.size.height > orig_content.size.height,
        "titled window must include titlebar height: frame={orig_frame:?}, content={orig_content:?}",
    );

    for cycle in 0..3 {
        assert!(delegate.set_simple_fullscreen(true), "cycle {cycle}: enter simple fullscreen");
        assert!(delegate.simple_fullscreen(), "cycle {cycle}: simple_fullscreen active");
        assert!(delegate.set_simple_fullscreen(false), "cycle {cycle}: exit simple fullscreen");
        assert!(!delegate.simple_fullscreen(), "cycle {cycle}: simple_fullscreen inactive");

        let frame = delegate.window().frame();
        let content = delegate.window().contentRectForFrameRect(frame);
        assert_eq!(delegate.window().styleMask(), orig_mask, "cycle {cycle}: styleMask mismatch");
        assert!(delegate.window().isMovable(), "cycle {cycle}: window must be movable after exit");
        assert!(
            rects_approx_eq(frame, orig_frame),
            "cycle {cycle}: outer frame drifted: got {frame:?}, expected {orig_frame:?}",
        );
        assert!(
            rects_approx_eq(content, orig_content),
            "cycle {cycle}: content rect drifted: got {content:?}, expected {orig_content:?}",
        );
    }
}

#[test]
fn non_resizable_fullsize_is_zoomed_and_set_style_mask_preserve_responder() {
    run_on_appkit_main();
}

fn non_resizable_fullsize_is_zoomed_and_set_style_mask_preserve_responder_on_main(
    mtm: objc2::MainThreadMarker,
) {
    use std::ptr;

    use objc2::ClassType;
    use objc2::rc::Retained;

    use super::fullscreen::rects_approx_eq;
    use crate::dpi::{LogicalSize, Size};
    use crate::window::WindowAttributes;

    let mut attrs = WindowAttributes::default();
    attrs.visible = false;
    attrs.decorations = true;
    attrs.resizable = false;
    attrs.macos.fullsize_content_view = true;
    attrs.inner_size = Some(Size::Logical(LogicalSize::new(420.0, 300.0)));

    let guard = TestWindowGuard::new(mtm, attrs);
    let delegate = &guard.delegate;
    let window = delegate.window();

    let child = test_views::TestFocusableChildView::new(mtm, rect(0.0, 0.0, 120.0, 40.0));
    delegate.view().addSubview(child.as_super());
    let child_resp = child.as_super().as_super();
    assert!(window.makeFirstResponder(Some(child_resp)));
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), child_resp)),
        "child NSView must be active first responder before probing is_zoomed",
    );

    let before_mask = window.styleMask();
    assert!(before_mask.contains(NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView));
    assert!(!before_mask.contains(NSWindowStyleMask::Resizable));
    let before_content = window.contentRectForFrameRect(window.frame());

    assert!(!delegate.is_zoomed());
    assert_eq!(window.styleMask(), before_mask, "is_zoomed must not mutate styleMask");
    assert!(
        rects_approx_eq(window.contentRectForFrameRect(window.frame()), before_content),
        "is_zoomed must not shift content rect",
    );
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), child_resp)),
        "is_zoomed must preserve child NSView first responder",
    );

    // Style mask changes must preserve an attached child NSView first responder.
    let toggled = before_mask | NSWindowStyleMask::Resizable;
    delegate.set_style_mask(toggled);
    assert_eq!(window.styleMask(), toggled);
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), child_resp)),
        "set_style_mask must preserve attached child NSView first responder",
    );
    delegate.set_style_mask(NSWindowStyleMask::Borderless);
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), child_resp)),
        "set_style_mask to Borderless must restore attached child NSView first responder",
    );
    delegate.set_style_mask(toggled);
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), child_resp)),
        "set_style_mask back from Borderless must preserve attached child NSView first responder",
    );

    // Detaching the child NSView causes set_style_mask to fall back safely to RuneView.
    child.removeFromSuperview();
    delegate.set_style_mask(before_mask);
    assert_eq!(window.styleMask(), before_mask);
    let view = delegate.view();
    let view_resp = view.as_super().as_super();
    assert!(
        window.firstResponder().is_some_and(|r| ptr::eq(Retained::as_ptr(&r), view_resp)),
        "set_style_mask must fall back to RuneView when previous child NSView is detached",
    );
}

#[test]
fn exclusive_fullscreen_preserves_shield_level_and_restores_window_level() {
    run_on_appkit_main();
}

fn exclusive_fullscreen_preserves_shield_level_and_restores_window_level_on_main(
    mtm: objc2::MainThreadMarker,
) {
    use objc2_app_kit::NSWindowLevel;
    use objc2_core_graphics::CGShieldingWindowLevel;

    use super::fullscreen::window_level_to_ns;
    use crate::dpi::PhysicalSize;
    use crate::monitor::{
        MonitorHandle, MonitorInfo, MonitorNativeId, VideoModeHandle, VideoModeInfo,
    };
    use crate::window::{Fullscreen, WindowAttributes, WindowLevel};

    let mut attrs = WindowAttributes::default();
    attrs.visible = false;
    attrs.window_level = WindowLevel::AlwaysOnTop;

    let guard = TestWindowGuard::new(mtm, attrs);
    let delegate = &guard.delegate;
    assert_eq!(delegate.state().window_level.get(), WindowLevel::AlwaysOnTop);
    assert_eq!(delegate.window().level(), window_level_to_ns(WindowLevel::AlwaysOnTop));

    let synthetic_monitor = MonitorHandle::new(MonitorInfo {
        name: Some("Synthetic".into()),
        size: PhysicalSize::new(1920, 1080),
        position: PhysicalPosition::new(0, 0),
        scale_factor: 2.0,
        refresh_rate_millihertz: Some(60_000),
        native_id: MonitorNativeId::Unknown(0),
        video_modes: vec![],
    });
    let mode = VideoModeHandle::new(
        synthetic_monitor,
        VideoModeInfo {
            size: PhysicalSize::new(1920, 1080),
            bit_depth: 32,
            refresh_rate_millihertz: 60_000,
        },
    );
    delegate.state().fullscreen.replace(Some(Fullscreen::Exclusive(mode)));
    let shield_level = CGShieldingWindowLevel() as NSWindowLevel + 1;
    delegate.reassert_exclusive_fullscreen_level();
    assert_eq!(delegate.window().level(), shield_level);

    // Updating window_level while Exclusive is active records it without demoting below shield.
    delegate.set_window_level(WindowLevel::AlwaysOnBottom);
    assert_eq!(delegate.state().window_level.get(), WindowLevel::AlwaysOnBottom);
    assert_eq!(delegate.window().level(), shield_level);

    // Restoring from fullscreen restores the recorded non-fullscreen window level.
    delegate.restore_state_from_fullscreen();
    assert_eq!(delegate.window().level(), window_level_to_ns(WindowLevel::AlwaysOnBottom));

    // Hiding a window before native fullscreen enters releases Exclusive state & shield level.
    let mode2 = VideoModeHandle::new(
        MonitorHandle::new(MonitorInfo {
            name: Some("Synthetic".into()),
            size: PhysicalSize::new(1920, 1080),
            position: PhysicalPosition::new(0, 0),
            scale_factor: 2.0,
            refresh_rate_millihertz: Some(60_000),
            native_id: MonitorNativeId::Unknown(0),
            video_modes: vec![],
        }),
        VideoModeInfo {
            size: PhysicalSize::new(1920, 1080),
            bit_depth: 32,
            refresh_rate_millihertz: 60_000,
        },
    );
    delegate.state().initial_fullscreen.set(true);
    delegate.state().fullscreen.replace(Some(Fullscreen::Exclusive(mode2)));
    delegate.reassert_exclusive_fullscreen_level();
    assert_eq!(delegate.window().level(), shield_level);
    delegate.set_visible(false);
    assert!(delegate.state().fullscreen.borrow().is_none());
    assert!(delegate.state().pending_fullscreen.borrow().is_none());
    assert_eq!(delegate.window().level(), window_level_to_ns(WindowLevel::AlwaysOnBottom));
}
