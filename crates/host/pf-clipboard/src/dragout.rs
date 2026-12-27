//! What is being dragged on this host, for a device whose pointer left the stream with a
//! button held (`design/clipboard-and-file-transfer.md` §9).
//!
//! Nothing tells a Wayland client that a drag reached the edge of a screen. So while a
//! device asks, [`Covers`] maps a transparent surface over every screen, on the layer above
//! all windows. The pointer's next motion puts a drag over one of them, and the drag's
//! offer names its files before any drop. The device then drags those files on its own
//! desktop and says how that ended:
//!
//! ```text
//! DragAsk ─► map ─► Seen::Mapped ─► the session lets the pointer's motion through
//!                   a drag enters ─► Seen::Files(text/uri-list)
//! DragEnd ─► back: unmap │ taken: accept, the release drops │ dropped: the release cancels
//! ```
//!
//! A held button that drags nothing keeps its events: the compositor sends them to the
//! surface that took the press. The covers take every other press, so they live no longer
//! than the ask: they go when the handle is dropped, and [`END_WAIT`] after an end.
//! A compositor without `zwlr_layer_shell_v1` (GNOME's) maps none.

use std::collections::HashMap;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use punktfunk_core::quic::{DRAG_BACK, DRAG_TAKEN};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

const URI_LIST: &str = "text/uri-list";

/// Covers whose end the device named are gone this long after, with or without the
/// button's release.
const END_WAIT: Duration = Duration::from_secs(2);

/// A file list longer than this is treated as none.
const LIST_MAX: usize = 4 << 20;

/// What the covers tell the session.
#[derive(Debug, PartialEq, Eq)]
pub enum Seen {
    /// Every cover is up. The pointer's next motion shows whether a drag is under it.
    Mapped,
    /// A drag is over a cover, with this `text/uri-list`. Empty: it carries no files.
    Files(Vec<u8>),
    /// The compositor has what [`Covers::end`] asked for.
    Settled,
}

/// The transparent surfaces over this host's screens, for one ask.
pub struct Covers {
    end: UnixStream,
    /// Closes when the covers are gone: the compositor maps none, the drag is over, or
    /// the end the device named has passed.
    pub seen: UnboundedReceiver<Seen>,
}

impl Covers {
    /// Maps them, on a thread of their own. Dropping the handle unmaps them.
    pub fn map() -> io::Result<Covers> {
        let (end, ends) = UnixStream::pair()?;
        let (tell, seen) = tokio::sync::mpsc::unbounded_channel();
        let covers = move || {
            if let Err(e) = run(ends, tell) {
                tracing::debug!(error = %e, "drag covers ended");
            }
        };
        std::thread::Builder::new()
            .name("punktfunk-drag".into())
            .spawn(covers)?;
        Ok(Covers { end, seen })
    }

    /// Covers a test plays: it reads the ends from the other socket and tells what is seen.
    pub fn scripted(end: UnixStream, seen: UnboundedReceiver<Seen>) -> Covers {
        Covers { end, seen }
    }

    /// What the device did with the drag, as a `DRAG_*` of core. [`Seen::Settled`] follows
    /// once the compositor has it. [`DRAG_BACK`] unmaps the covers.
    pub fn end(&mut self, end: u8) {
        let _ = self.end.write_all(&[end]);
    }
}

/// One screen's cover.
struct Cover {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    mapped: bool,
}

#[derive(Default)]
struct Globals {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    data: Option<WlDataDeviceManager>,
    layers: Option<ZwlrLayerShellV1>,
    viewporter: Option<WpViewporter>,
    outputs: Vec<WlOutput>,
}

struct State {
    globals: Globals,
    buffer: Option<WlBuffer>,
    covers: Vec<Cover>,
    /// The types of each offer the compositor announced, until a drag enters with one.
    offers: HashMap<ObjectId, Vec<String>>,
    /// The drag over a cover: its offer and the serial it entered with.
    over: Option<(WlDataOffer, u32)>,
    /// The file list as it arrives.
    list: Option<(OwnedFd, Vec<u8>)>,
    /// The device took the files, and the source agreed to a copy.
    accepted: bool,
    copies: bool,
    dropped: bool,
    /// The drag is gone from the covers, or the compositor closed one.
    over_now: bool,
    session: UnboundedSender<Seen>,
}

impl State {
    fn tell(&self, seen: Seen) {
        let _ = self.session.send(seen);
    }

    /// One cover on each screen. An error names what the compositor lacks.
    fn map(&mut self, qh: &QueueHandle<State>) -> io::Result<()> {
        let lacks = |what| io::Error::new(io::ErrorKind::Unsupported, what);
        let g = &self.globals;
        let compositor = g
            .compositor
            .as_ref()
            .ok_or_else(|| lacks("wl_compositor"))?;
        let layers = g.layers.as_ref().ok_or_else(|| lacks("layer shell"))?;
        let viewporter = g.viewporter.as_ref().ok_or_else(|| lacks("viewporter"))?;
        let shm = g.shm.as_ref().ok_or_else(|| lacks("wl_shm"))?;
        let seat = g.seat.as_ref().ok_or_else(|| lacks("wl_seat"))?;
        let data = g.data.as_ref().filter(|data| data.version() >= 3);
        let data = data.ok_or_else(|| lacks("data device v3"))?;
        data.get_data_device(seat, qh, ());

        // One transparent pixel, which each cover stretches over its screen.
        let pixel = rustix::fs::memfd_create("punktfunk-drag", rustix::fs::MemfdFlags::CLOEXEC)?;
        rustix::fs::ftruncate(&pixel, 4)?;
        let pool = shm.create_pool(pixel.as_fd(), 4, qh, ());
        self.buffer = Some(pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, ()));
        pool.destroy();

        // No screen listed: the compositor picks one.
        let screens: Vec<Option<&WlOutput>> = match g.outputs.as_slice() {
            [] => vec![None],
            outputs => outputs.iter().map(Some).collect(),
        };
        for (at, screen) in screens.into_iter().enumerate() {
            let surface = compositor.create_surface(qh, ());
            let space = "punktfunk-drag".to_owned();
            let layer = layers.get_layer_surface(&surface, screen, Layer::Overlay, space, qh, at);
            layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer.set_size(0, 0);
            // Under the panels too, and it takes no keyboard.
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            let viewport = viewporter.get_viewport(&surface, qh, ());
            surface.commit();
            self.covers.push(Cover {
                surface,
                layer,
                viewport,
                mapped: false,
            });
        }
        Ok(())
    }

    fn unmap(&mut self) {
        for cover in self.covers.drain(..) {
            cover.viewport.destroy();
            cover.layer.destroy();
            cover.surface.destroy();
        }
    }

    /// Asks the drag's source for its file list.
    fn read(&mut self, offer: &WlDataOffer, conn: &Connection) -> bool {
        let Ok((reader, writer)) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) else {
            return false;
        };
        offer.receive(URI_LIST.into(), writer.as_fd());
        let _ = conn.flush();
        self.list = Some((reader, Vec::new()));
        true
    }

    /// The next piece of the file list. `Some` once it is whole, empty for one that
    /// failed or is too long.
    fn piece(&mut self) -> Option<Vec<u8>> {
        let (reader, list) = self.list.as_mut()?;
        let mut piece = [0u8; 16 * 1024];
        let whole = match rustix::io::read(&*reader, &mut piece[..]) {
            Ok(0) => std::mem::take(list),
            Ok(n) if list.len() + n <= LIST_MAX => {
                list.extend_from_slice(&piece[..n]);
                return None;
            }
            _ => Vec::new(),
        };
        self.list = None;
        Some(whole)
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut State,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<State>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        let g = &mut state.globals;
        match interface.as_str() {
            "wl_compositor" => g.compositor = Some(registry.bind(name, version.min(4), qh, ())),
            "wl_shm" => g.shm = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" if g.seat.is_none() => {
                g.seat = Some(registry.bind(name, version.min(5), qh, ()));
            }
            "wl_data_device_manager" => g.data = Some(registry.bind(name, version.min(3), qh, ())),
            "zwlr_layer_shell_v1" => g.layers = Some(registry.bind(name, 1, qh, ())),
            "wp_viewporter" => g.viewporter = Some(registry.bind(name, 1, qh, ())),
            "wl_output" => g.outputs.push(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for State {
    fn event(
        state: &mut State,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        at: &usize,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                let Some(cover) = state.covers.get_mut(*at) else {
                    return;
                };
                let side = |px: u32| i32::try_from(px.max(1)).unwrap_or(i32::MAX);
                cover.viewport.set_destination(side(width), side(height));
                cover.surface.attach(state.buffer.as_ref(), 0, 0);
                cover.surface.commit();
                cover.mapped = true;
            }
            zwlr_layer_surface_v1::Event::Closed => state.over_now = true,
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut State,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.offers.insert(id.id(), Vec::new());
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                let types = id
                    .as_ref()
                    .and_then(|offer| state.offers.remove(&offer.id()));
                let files = types.is_some_and(|types| types.iter().any(|t| t == URI_LIST));
                match id.filter(|offer| files && state.read(offer, conn)) {
                    Some(offer) => state.over = Some((offer, serial)),
                    None => state.tell(Seen::Files(Vec::new())),
                }
            }
            wl_data_device::Event::Drop => {
                state.dropped = true;
                // The source hears of a finished copy once its list was read again.
                let taken = state.accepted && state.copies;
                let reads = state.over.as_ref().map(|(offer, _)| offer.clone());
                if !reads.is_some_and(|offer| taken && state.read(&offer, conn)) {
                    state.over_now = true;
                }
            }
            // A dropped offer stays this client's until it is finished, whatever leaves.
            wl_data_device::Event::Leave => state.over_now |= !state.dropped,
            // The clipboard's offer, which a cover never reads.
            wl_data_device::Event::Selection { id: Some(offer) } => {
                state.offers.remove(&offer.id());
                offer.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        state: &mut State,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                if let Some(types) = state.offers.get_mut(&offer.id()) {
                    types.push(mime_type);
                }
            }
            wl_data_offer::Event::Action { dnd_action } => {
                state.copies = dnd_action == WEnum::Value(DndAction::Copy);
            }
            _ => {}
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WlDataDeviceManager);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore WlOutput);

/// The covers' thread: maps them, reports what enters, and does what `ends` says. It
/// returns, which unmaps them, when `ends` closes or the drag is over.
fn run(mut ends: UnixStream, session: UnboundedSender<Seen>) -> io::Result<()> {
    let wl = |e: wayland_client::backend::WaylandError| io::Error::other(e);
    let conn = match pf_host_config::session::wayland_stream() {
        Some(Ok(stream)) => Connection::from_socket(stream),
        Some(Err(_)) => Err(wayland_client::ConnectError::NoCompositor),
        None => Connection::connect_to_env(),
    };
    let conn = conn.map_err(io::Error::other)?;
    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State {
        globals: Globals::default(),
        buffer: None,
        covers: Vec::new(),
        offers: HashMap::new(),
        over: None,
        list: None,
        accepted: false,
        copies: false,
        dropped: false,
        over_now: false,
        session,
    };
    queue.roundtrip(&mut state).map_err(io::Error::other)?;
    state.map(&qh)?;

    let mut told_mapped = false;
    let mut until: Option<Instant> = None;
    loop {
        queue
            .dispatch_pending(&mut state)
            .map_err(io::Error::other)?;
        if !told_mapped && state.covers.iter().all(|cover| cover.mapped) {
            // The compositor has every cover's buffer once it answers.
            queue.roundtrip(&mut state).map_err(io::Error::other)?;
            state.tell(Seen::Mapped);
            told_mapped = true;
        }
        if state.over_now {
            return Ok(());
        }
        conn.flush().map_err(wl)?;
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        let left = until.map(|until| until.saturating_duration_since(Instant::now()));
        let left = left.and_then(|left| Timespec::try_from(left).ok());
        let any = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
        let wayland = guard.connection_fd();
        let mut fds = vec![PollFd::new(&wayland, any), PollFd::new(&ends, any)];
        fds.extend(state.list.as_ref().map(|(fd, _)| PollFd::new(fd, any)));
        match poll(&mut fds, left.as_ref()) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
        let ready: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
        drop(fds);
        if ready[0] {
            guard.read().map_err(wl)?;
        } else {
            drop(guard);
        }
        if ready[1] {
            let mut end = [0u8];
            if !matches!(ends.read(&mut end), Ok(1)) {
                return Ok(());
            }
            match end[0] {
                DRAG_BACK => state.unmap(),
                DRAG_TAKEN => {
                    if let Some((offer, serial)) = &state.over {
                        offer.accept(*serial, Some(URI_LIST.into()));
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                        state.accepted = true;
                    }
                }
                _ => {}
            }
            queue.roundtrip(&mut state).map_err(io::Error::other)?;
            state.tell(Seen::Settled);
            if end[0] == DRAG_BACK {
                return Ok(());
            }
            until = Some(Instant::now() + END_WAIT);
        }
        if ready.get(2) == Some(&true) {
            let Some(list) = state.piece() else {
                continue;
            };
            if !state.dropped {
                state.tell(Seen::Files(list));
            } else if let Some((offer, _)) = state.over.take() {
                offer.finish();
                offer.destroy();
                // A compositor drops what a client wrote just before it closed its socket.
                queue.roundtrip(&mut state).map_err(io::Error::other)?;
                return Ok(());
            }
        }
    }
}
