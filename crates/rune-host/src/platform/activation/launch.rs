//! Launch tokens (`AppHandle::activation_token`): one `xdg_activation_v1` token for another
//! program, for a press taken earlier. Each request has its own binding, on the connection the
//! press was made on, and belongs to the host, not to a window: the window of the press may be
//! hidden or gone by the time the answer comes.

use rune_wayland::protocol::wl_registry::WlRegistry;
use rune_wayland::protocol::wl_seat::WlSeat;
use rune_wayland::protocol::wl_surface::WlSurface;
use rune_wayland::{Connection, EventQueue, Proxy};
use rune_wayland::xdg::activation::v1::client::xdg_activation_token_v1::XdgActivationTokenV1;
use rune_wayland::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use crate::app::requests::{LaunchReply, LaunchRequest};
use crate::platform::wayland::activation::{TOKEN_TIMEOUT, begin_token_request};
use crate::platform::wayland::drain_queue;
use crate::time::Instant;

use super::{QueueState, TokenOwner, TokenWire, bind, is_fatal_wayland_error, release_seat};

/// One launch token on its way from the compositor. Dropping it destroys what it bound and,
/// unless it was answered, answers with none.
#[doc(hidden)] pub struct PendingLaunch {
    conn: Connection,
    queue: EventQueue<QueueState>,
    state: QueueState,
    registry: Option<WlRegistry>,
    activation: Option<XdgActivationV1>,
    seat: Option<WlSeat>,
    token: Option<XdgActivationTokenV1>,
    reply: Option<LaunchReply>,
    deadline: Instant,
}

impl PendingLaunch {
    /// Sends the request, after one roundtrip for the globals. None, with the reply answered,
    /// where no token can be asked for: no protocol, no seat, or a dead connection.
    pub fn start(conn: Connection, request: LaunchRequest, now: Instant) -> Option<Self> {
        let LaunchRequest { press, app_id, reply } = request;
        if !is_alive(&conn) {
            return None;
        }
        let queue = conn.new_event_queue::<QueueState>();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut launch = Self {
            conn,
            queue,
            state: QueueState::default(),
            registry: Some(registry),
            activation: None,
            seat: None,
            token: None,
            reply: Some(reply),
            deadline: now + TOKEN_TIMEOUT,
        };
        launch.queue.roundtrip(&mut launch.state).ok()?;
        let registry = launch.registry.as_ref()?;
        let handle = launch.queue.handle();
        let global = *launch.state.activation_globals.first()?;
        let version = *launch.state.seat_globals.get(&press.seat)?;
        launch.activation = Some(registry.bind::<XdgActivationV1, _, _>(global, 1, &handle, ()));
        launch.seat = Some(registry.bind::<WlSeat, _, _>(press.seat, version.min(5), &handle, press.seat));
        // The surface of the press, when it is still there: the request is good without one.
        let surface = crate::platform::wayland::serial::wire::live_surface(launch.conn.backend().display_ptr() as usize, press.surface)
            .and_then(|id| WlSurface::from_id(&launch.conn, id).ok());
        let mut wire = TokenWire {
            conn: &launch.conn,
            queue: &mut launch.queue,
            state: &mut launch.state,
            activation: launch.activation.as_ref()?,
            owner: TokenOwner::Launch,
            seat: launch.seat.as_ref(),
            source_surface: surface.as_ref(),
            token: None,
        };
        let is_sent = begin_token_request(&mut wire, Some(press.serial), app_id.as_deref());
        let token = wire.token.take();
        launch.token = token;
        is_sent.then_some(launch)
    }

    /// Reads what has arrived, without blocking. False once the request is over: answered, timed
    /// out, or its connection is dead.
    pub fn poll(&mut self, now: Instant) -> bool {
        if !is_alive(&self.conn) || !drain_queue(&mut self.queue, &mut self.state) {
            return false;
        }
        if let Some(token) = self.state.launched.take() {
            if let Some(reply) = self.reply.take() {
                reply.answer(Some(token).filter(|t| !t.is_empty()));
            }
            return false;
        }
        self.queue.flush().ok();
        now < self.deadline
    }

    pub fn has_pending_events(&self) -> bool {
        is_alive(&self.conn) && self.queue.prepare_read().is_none()
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

/// Whether `conn`'s display may still be used.
fn is_alive(conn: &Connection) -> bool {
    crate::platform::wayland::teardown::display_liveness(conn.backend().display_ptr() as usize)
        .load(std::sync::atomic::Ordering::Acquire)
        && !crate::platform::wayland::foreign_connection_is_dead(conn)
        && !conn.backend().last_error().as_ref().is_some_and(is_fatal_wayland_error)
}

impl Drop for PendingLaunch {
    fn drop(&mut self) {
        if !is_alive(&self.conn) {
            return;
        }
        self.state.tearing_down = true;
        let _ = drain_queue(&mut self.queue, &mut self.state);
        if let Some(token) = self.token.take() {
            token.destroy();
        }
        if let Some(seat) = self.seat.take() {
            release_seat(&self.conn, seat);
        }
        if let Some(activation) = self.activation.take() {
            activation.destroy();
        }
        if let Some(registry) = self.registry.take() {
            let wl_fixes = self.state.wl_fixes.take();
            bind::destroy_registry(&self.conn, registry, wl_fixes);
        }
        if drain_queue(&mut self.queue, &mut self.state) {
            self.queue.flush().ok();
        }
    }
}
