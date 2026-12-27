//! Discrete input held, in order, while the app has an answer outstanding ([`set_input_hold`]).
//!
//! A host that hands input to an app running on another thread can have the app's answer to one
//! input still on its way when the next one arrives. Judged against the tree from before that
//! answer, a second click lands on a control that is still disabled, and a Tab skips a group
//! that is about to be enabled. With a hold set, each discrete input (a button, a key,
//! input-method text, a touch's start or end) asks it whether to wait. A held input waits with
//! every input of its window after it, in order; it is fed through the ordinary path once the
//! hold lets it go and the window's tree has been rebuilt, with the time it arrived.
//!
//! Pointer motion, scrolling and gestures never start a hold: they wait only behind an input
//! already held, coalesced to their last position. Lifecycle, focus, geometry, redraws and close
//! requests are never held.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use winit::event::{ElementState, Ime, TouchPhase, WindowEvent};
use winit::window::WindowId;

use crate::time::Instant;

/// The kind of input a hold is asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldInput {
    /// A pointer button's press or release, or a touch's start or end.
    Pointer,
    /// A key's press, repeat or release, or text from an input method.
    Key,
}

/// What a hold says of an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputHold {
    /// Handle it now (and what waits behind it, up to the next input that asks).
    Go,
    /// Keep it, and everything of its window after it, until the next time it is asked.
    Wait,
    /// Discard it. A release (a button's, a key's, a touch's end) is never discarded: it is
    /// handled as `Go`, so that nothing stays pressed.
    Drop,
}

static HOOK: OnceLock<fn(HoldInput) -> InputHold> = OnceLock::new();
static HELD: AtomicBool = AtomicBool::new(false);
/// Asks the popups whether they have input they have not handled yet ([`set_popup_input_probe`]).
static POPUP_INPUT: OnceLock<fn() -> bool> = OnceLock::new();

/// Most inputs kept at once; past it new input is discarded, but a release, which is kept past
/// it so that nothing stays pressed.
const CAP: usize = 256;
/// How long an input the hold let go waits at most for its window's tree to be rebuilt.
const REBUILD_WAIT: Duration = Duration::from_millis(100);

/// Sets the process's input hold, once. `hold` is asked from the event loop's thread, for each
/// discrete input as it arrives and again for the one at the head of the queue each time the
/// loop is about to wait; whoever answers `Wait` wakes the loop when the answer may change.
///
/// Linux only for now; elsewhere it does nothing. On macOS and Windows a key's and a press's
/// handlers read what the platform keeps beside the event being dispatched (AppKit's key
/// commands and direct commits, its current event; Win32's activating press), which a held event
/// would find gone or replaced by a later one's.
pub fn set_input_hold(hold: fn(HoldInput) -> InputHold) {
    #[cfg(target_os = "linux")]
    let _ = HOOK.set(hold);
    #[cfg(not(target_os = "linux"))]
    let _ = hold;
}

/// Sets, once, how the popups are asked whether they were sent input they have not handled yet.
/// The probe first sorts what is already read into the popups' queue (it never reads the socket)
/// and wakes their hosts, so that they handle it. Set by the popups' own code when the first
/// popup opens; without a popup it is never set, and with none open it answers at once.
#[doc(hidden)] pub fn set_popup_input_probe(probe: fn() -> bool) {
    let _ = POPUP_INPUT.set(probe);
}

/// Whether a popup has input it has not handled yet. A popup's input and a window's come in one
/// order over one connection, but in two queues, and the window's is handled first: a button or
/// key of a window's must not be judged before an earlier one of a popup's has had its effect.
fn popup_input_waiting() -> bool {
    POPUP_INPUT.get().is_some_and(|probe| probe())
}

/// Whether `event`, just arrived, must wait for input a popup has not handled yet. Only discrete
/// input asks: the rest never starts a hold.
pub(crate) fn behind_popup_input(event: &WindowEvent) -> bool {
    HOOK.get().is_some() && REPLAY.with(Cell::get).is_none() && kind(event).is_some() && popup_input_waiting()
}

/// Whether input is waiting in the hold.
pub fn input_held() -> bool {
    HELD.load(Ordering::Acquire)
}

/// Whether the event being handled comes out of the hold.
pub fn input_replayed() -> bool {
    REPLAY.with(Cell::get).is_some()
}

struct Held {
    window: WindowId,
    event: WindowEvent,
    arrived: Instant,
    kind: Option<HoldInput>,
}

thread_local! {
    static QUEUE: RefCell<VecDeque<Held>> = const { RefCell::new(VecDeque::new()) };
    static REPLAY: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Since when the input at the head was let go while its window's tree was not rebuilt.
    static LET_GO: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// When the loop must turn again for the input at the head, let go while its window's tree is not
/// rebuilt: it goes then, rebuilt or not, whatever else arrives meanwhile.
pub(crate) fn deadline() -> Option<Instant> {
    LET_GO.with(Cell::get).map(|since| since + REBUILD_WAIT)
}

/// The arrival time of the event being fed from the hold (`input::time::arrived`).
pub(crate) fn replay_time() -> Option<Instant> {
    REPLAY.with(Cell::get)
}

fn kind(ev: &WindowEvent) -> Option<HoldInput> {
    match ev {
        WindowEvent::MouseInput { .. } => Some(HoldInput::Pointer),
        WindowEvent::Touch(t) if t.phase != TouchPhase::Moved => Some(HoldInput::Pointer),
        WindowEvent::KeyboardInput { is_synthetic: false, .. } => Some(HoldInput::Key),
        WindowEvent::Ime(Ime::Commit(_) | Ime::Preedit(..)) => Some(HoldInput::Key),
        _ => None,
    }
}

/// A button or a finger going down: what it lands on is decided now.
pub(crate) fn is_press(ev: &WindowEvent) -> bool {
    match ev {
        WindowEvent::MouseInput { state, .. } => *state == winit::event::ElementState::Pressed,
        WindowEvent::Touch(t) => t.phase == TouchPhase::Started,
        _ => false,
    }
}

/// Input, which keeps its order behind a held input (the pointer's movement behind a held pointer
/// input only, `is_pointer_motion`); the rest never waits.
fn is_input(ev: &WindowEvent) -> bool {
    matches!(
        ev,
        WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Ime(_)
            | WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::PinchGesture { .. }
            | WindowEvent::PanGesture { .. }
            | WindowEvent::DoubleTapGesture { .. }
            | WindowEvent::RotationGesture { .. }
            | WindowEvent::TouchpadPressure { .. }
            | WindowEvent::Touch(_)
    )
}

/// The pointer's own movement: motion, entering and leaving, scrolling, gestures, a touch's
/// move. It waits behind a held pointer input (a press replayed after the view scrolled or the
/// pointer moved on would land on what is there now), and passes held keys, which do not
/// depend on where the pointer is.
fn is_pointer_motion(ev: &WindowEvent) -> bool {
    match ev {
        WindowEvent::Touch(t) => t.phase == TouchPhase::Moved,
        _ => matches!(
            ev,
            WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorEntered { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::PinchGesture { .. }
                | WindowEvent::PanGesture { .. }
                | WindowEvent::DoubleTapGesture { .. }
                | WindowEvent::RotationGesture { .. }
                | WindowEvent::TouchpadPressure { .. }
        ),
    }
}

/// A button's or a key's release, or a touch's end: what a `Drop` must not discard.
fn is_release(ev: &WindowEvent) -> bool {
    match ev {
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Released,
        WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Released,
        WindowEvent::Touch(t) => matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
        _ => false,
    }
}

/// The hook's verdict on `ev` of kind `k`, a release's `Drop` read as `Go`.
fn answer(hold: fn(HoldInput) -> InputHold, k: HoldInput, ev: &WindowEvent) -> InputHold {
    match hold(k) {
        InputHold::Drop if is_release(ev) => InputHold::Go,
        v => v,
    }
}

/// A key's auto-repeat, by its physical key.
fn repeat_of(ev: &WindowEvent) -> Option<winit::keyboard::PhysicalKey> {
    match ev {
        WindowEvent::KeyboardInput { event, .. } if event.repeat && event.state == ElementState::Pressed => Some(event.physical_key),
        _ => None,
    }
}

/// Takes `event` into the hold when it must wait or be discarded; gives it back otherwise.
/// `queued`: the window holds handlers of earlier input it has not run yet, whose events the
/// app has therefore not been sent: a discrete input waits for them too.
pub(crate) fn take(window: WindowId, event: WindowEvent, queued: bool) -> Option<WindowEvent> {
    let Some(hold) = HOOK.get() else { return Some(event) };
    if REPLAY.with(Cell::get).is_some() || !is_input(&event) {
        return Some(event);
    }
    let k = kind(&event);
    let verdict = k.map(|k| answer(*hold, k, &event));
    if verdict == Some(InputHold::Drop) {
        return None;
    }
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        let motion = is_pointer_motion(&event);
        let behind = q.iter().any(|h| h.window == window && (!motion || h.kind == Some(HoldInput::Pointer)));
        if !behind && verdict != Some(InputHold::Wait) && !(k.is_some() && queued) {
            return Some(event);
        }
        if q.len() >= CAP && !is_release(&event) {
            return None;
        }
        // Motion behind a held input keeps only its last position; the one before a held
        // button stays, so the press lands where it was made.
        if matches!(event, WindowEvent::CursorMoved { .. })
            && let Some(last) = q.back_mut()
            && last.window == window
            && matches!(last.event, WindowEvent::CursorMoved { .. })
        {
            last.event = event;
            return None;
        }
        // A key's repeats coalesce: one waits at a time, until its release.
        if let Some(key) = repeat_of(&event)
            && q.iter().rev().take_while(|h| h.window != window || !matches!(&h.event, WindowEvent::KeyboardInput { event: e, .. } if e.physical_key == key && !e.repeat)).any(|h| h.window == window && repeat_of(&h.event) == Some(key))
        {
            return None;
        }
        let arrived = {
            let _scope = crate::input::time::arrived(&event);
            crate::input::time::current().unwrap_or_else(crate::time::now)
        };
        q.push_back(Held { window, event, arrived, kind: k });
        HELD.store(true, Ordering::Release);
        None
    })
}

/// The next input the hold lets go, with when it arrived. `current` tells whether a window's
/// tree has been rebuilt from the app's last answer and its queued input handlers have run
/// (`None`: the window is gone, and its input with it).
pub(crate) fn next(mut current: impl FnMut(WindowId) -> Option<bool>) -> Option<(WindowId, WindowEvent, Instant)> {
    let hold = HOOK.get()?;
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        let out = loop {
            let Some(head) = q.front() else { break None };
            // The moment the head was let go is the head's only while it stays let go: a head
            // told to wait again, or a new head, starts without it (`deadline`).
            let Some(rebuilt) = current(head.window) else {
                q.pop_front();
                LET_GO.with(|c| c.set(None));
                continue;
            };
            if let Some(k) = head.kind {
                match answer(*hold, k, &head.event) {
                    InputHold::Wait => {
                        LET_GO.with(|c| c.set(None));
                        break None;
                    }
                    InputHold::Drop => {
                        q.pop_front();
                        LET_GO.with(|c| c.set(None));
                        continue;
                    }
                    InputHold::Go => {}
                }
                // A popup's earlier input not handled yet is waited for as the rebuild is: no
                // longer than that, so that a popup nothing steps cannot keep input.
                if !rebuilt || popup_input_waiting() {
                    let since = LET_GO.with(|c| *c.get().get_or_insert_with(crate::time::now));
                    LET_GO.with(|c| c.set(Some(since)));
                    if crate::time::now().saturating_duration_since(since) < REBUILD_WAIT {
                        break None;
                    }
                }
            }
            LET_GO.with(|c| c.set(None));
            break q.pop_front().map(|h| (h.window, h.event, h.arrived));
        };
        HELD.store(!q.is_empty(), Ordering::Release);
        out
    })
}

/// While alive, the event being handled is one fed from the hold, which arrived at `at`.
pub(crate) struct Replay;

impl Replay {
    pub(crate) fn new(at: Instant) -> Self {
        REPLAY.with(|r| r.set(Some(at)));
        Self
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        REPLAY.with(|r| r.set(None));
    }
}
