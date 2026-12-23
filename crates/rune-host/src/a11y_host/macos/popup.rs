//! A popup for assistive clients: what its view and its panel answer, and whose focus they follow.
//!
//! The panel is never the key window, so AppKit never asks it which element has the focus. It asks
//! the view of the key window, and that one answers with the popup's element.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::rc::{self, Rc};

use rune_a11y::macos::Adapter as CoreAdapter;
use rune_core::fx::FxHashMap;
use rune_objc::app_kit::{NSAccessibilityUnknownRole, NSView, NSWindow};
use rune_objc::foundation::{NSArray, NSObject, NSPoint};
use rune_objc::{
    AnyObject, ClassBuilder, Imp, Retained, Sel, Weak, class, msg_send, msg_send_super, sel,
};
use winit::platform::macos::{MacosA11yQuery, MacosA11yViewHandler};

use super::native::AdapterState;

thread_local! {
    /// Who answers for the view of each popup, by the view's address.
    static HANDLERS: RefCell<FxHashMap<usize, Rc<dyn MacosA11yViewHandler>>> =
        RefCell::new(FxHashMap::default());
    /// The popup whose focus clients follow.
    static FOLLOWED: RefCell<Option<Followed>> = const { RefCell::new(None) };
}

struct Followed {
    key: usize,
    view: Weak<NSView>,
    state: rc::Weak<RefCell<AdapterState>>,
}

fn key_of(view: &NSView) -> usize {
    ptr::from_ref(view).addr()
}

/// A popup's side of its adapter.
#[doc(hidden)] pub struct Popup {
    key: usize,
    /// Whether clients ever followed its focus.
    was_followed: bool,
}

impl Popup {
    /// Lets `handler` answer for `view`, until [`Self::close`].
    #[doc(hidden)] pub fn new(view: &NSView, handler: Rc<dyn MacosA11yViewHandler>) -> Self {
        let key = key_of(view);
        let before = HANDLERS.with(|all| all.borrow_mut().insert(key, handler));
        drop(before);
        Self { key, was_followed: false }
    }

    /// Clients follow this popup's focus from now on, or no longer.
    #[doc(hidden)] pub fn focus(
        &mut self,
        focused: bool,
        view: &Weak<NSView>,
        state: &Rc<RefCell<AdapterState>>,
    ) {
        if !focused {
            self.unfollow();
            return;
        }
        self.was_followed = true;
        let now = view.load().map(|view| Followed {
            key: self.key,
            view: Weak::from_retained(&view),
            state: Rc::downgrade(state),
        });
        FOLLOWED.with(|followed| *followed.borrow_mut() = now);
    }

    fn unfollow(&self) {
        FOLLOWED.with(|followed| {
            let mut followed = followed.borrow_mut();
            if followed.as_ref().is_some_and(|f| f.key == self.key) {
                *followed = None;
            }
        });
    }

    /// The popup goes, its panel still there: gives the focus back to the window the popup opened
    /// from. A popup opened from a popup leaves that to the first.
    #[doc(hidden)] pub fn close(&mut self, view: &Weak<NSView>, state: &RefCell<AdapterState>) {
        let is_heard = state.try_borrow().is_ok_and(|s| s.adapter.is_active());
        self.unfollow();
        let handler = HANDLERS.with(|all| all.borrow_mut().remove(&self.key));
        drop(handler);
        if !self.was_followed || !is_heard {
            return;
        }
        let window = view.load().and_then(|view| view.window()).and_then(|panel| parent_of(&panel));
        if let Some(window) = window
            && !is_popup(&window)
            && let Some(element) = focus_in(&window)
        {
            CoreAdapter::raise_focus_on(&element);
        }
    }
}

/// The popup whose focus clients follow, when it was opened from the window of `view`, itself or
/// through other popups.
#[doc(hidden)] pub fn followed_from(view: &NSView) -> Option<Rc<RefCell<AdapterState>>> {
    let (popup, state) = FOLLOWED.with(|followed| {
        let followed = followed.try_borrow().ok()?;
        let followed = followed.as_ref()?;
        Some((followed.view.load()?, followed.state.upgrade()?))
    })?;
    let asked = view.window()?;
    let panel = popup.window()?;
    let mut above = parent_of(&panel)?;
    while !ptr::eq(above.as_ptr(), asked.as_ptr()) {
        above = parent_of(&above)?;
    }
    Some(state)
}

fn parent_of(window: &NSWindow) -> Option<Retained<NSWindow>> {
    // SAFETY: `window` is live on the main thread; `parentWindow` returns a `+0` window or nil.
    unsafe { Retained::retain_raw(msg_send![window, parentWindow]) }
}

fn is_popup(window: &NSWindow) -> bool {
    window
        .content_view()
        .is_some_and(|view| HANDLERS.with(|all| all.borrow().contains_key(&key_of(&view))))
}

/// The element with the focus, as the view that gets the keys of `window` says.
fn focus_in(window: &NSWindow) -> Option<Retained<NSObject>> {
    let responder = window.first_responder()?;
    if !responder.is_kind_of_class(class!(NSView)) {
        return None;
    }
    // SAFETY: `responder` is a live `NSView`; the getter returns a `+0` object or nil.
    unsafe { Retained::retain_raw(msg_send![&*responder, accessibilityFocusedUIElement]) }
}

/// What the handler of `view` answers. `None` where there is none, or it leaves it to AppKit.
fn answer<T>(
    view: &NSView,
    ask: impl FnOnce(&dyn MacosA11yViewHandler) -> MacosA11yQuery<Retained<T>>,
) -> Option<*mut T> {
    let handler = HANDLERS.with(|all| {
        let all = all.try_borrow().ok()?;
        all.get(&key_of(view)).map(Rc::clone)
    })?;
    match catch_unwind(AssertUnwindSafe(|| ask(&*handler))) {
        Ok(MacosA11yQuery::Handled(found)) => {
            Some(found.map_or_else(ptr::null_mut, Retained::autorelease))
        }
        Ok(MacosA11yQuery::FallbackToSuper) | Err(_) => None,
    }
}

unsafe extern "C-unwind" fn view_children(this: *mut AnyObject, _cmd: Sel) -> *mut NSArray {
    // SAFETY: AppKit sends this to a live popup view.
    let view = unsafe { &*this.cast::<NSView>() };
    answer(view, |handler| handler.accessibility_children(view)).unwrap_or_else(|| {
        // SAFETY: `NSView` implements the getter.
        unsafe { msg_send_super![view, class!(NSView), accessibilityChildren] }
    })
}

unsafe extern "C-unwind" fn view_focus(this: *mut AnyObject, _cmd: Sel) -> *mut NSObject {
    // SAFETY: AppKit sends this to a live popup view.
    let view = unsafe { &*this.cast::<NSView>() };
    answer(view, |handler| handler.accessibility_focused_ui_element(view)).unwrap_or_else(|| {
        // SAFETY: `NSView` implements the getter.
        unsafe { msg_send_super![view, class!(NSView), accessibilityFocusedUIElement] }
    })
}

unsafe extern "C-unwind" fn view_hit_test(
    this: *mut AnyObject,
    _cmd: Sel,
    point: NSPoint,
) -> *mut NSObject {
    // SAFETY: AppKit sends this to a live popup view.
    let view = unsafe { &*this.cast::<NSView>() };
    answer(view, |handler| handler.accessibility_hit_test(view, point)).unwrap_or_else(|| {
        // SAFETY: `NSView` implements the method.
        unsafe { msg_send_super![view, class!(NSView), accessibilityHitTest: point] }
    })
}

unsafe extern "C-unwind" fn panel_role(_this: *mut AnyObject, _cmd: Sel) -> *const AnyObject {
    // SAFETY: an immutable AppKit static.
    unsafe { NSAccessibilityUnknownRole }
}

unsafe extern "C-unwind" fn panel_subrole(_this: *mut AnyObject, _cmd: Sel) -> *const AnyObject {
    crate::ns_string!("")
}

/// The methods by which clients reach the tree of a popup's view.
#[doc(hidden)] pub fn add_view_methods(builder: &mut ClassBuilder) {
    // SAFETY: each function has the ABI and the type encoding of its `NSView` selector.
    unsafe {
        let children = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut NSArray,
            Imp,
        >(view_children);
        let focus = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut NSObject,
            Imp,
        >(view_focus);
        let hit_test = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSPoint) -> *mut NSObject,
            Imp,
        >(view_hit_test);
        builder.add_method(sel!(accessibilityChildren), children, c"@@:");
        builder.add_method(sel!(accessibilityFocusedUIElement), focus, c"@@:");
        builder.add_method(sel!(accessibilityHitTest:), hit_test, c"@@:{CGPoint=dd}");
    }
}

/// Keeps a popup's panel quiet. As AppKit describes it, clients announce a system dialog before the
/// menu in it. It stays an element: without one they do not follow the focus into it.
#[doc(hidden)] pub fn add_panel_methods(builder: &mut ClassBuilder) {
    // SAFETY: each function has the ABI and the type encoding of its `NSWindow` selector.
    unsafe {
        let role = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *const AnyObject,
            Imp,
        >(panel_role);
        let subrole = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *const AnyObject,
            Imp,
        >(panel_subrole);
        builder.add_method(sel!(accessibilityRole), role, c"@@:");
        builder.add_method(sel!(accessibilitySubrole), subrole, c"@@:");
    }
}
