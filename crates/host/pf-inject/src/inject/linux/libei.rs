//! libei input injection — the portable EI-sender path.
//!
//! Reach an EIS server through [`EiSource`]: the xdg RemoteDesktop portal, Mutter's or
//! KWin's direct RemoteDesktop API, or a gamescope `LIBEI_SOCKET` path relayed in a file.
//! `reis` drives the connection as an EI sender: bind seat capabilities, then per
//! device `start_emulating` → emit → `frame`.
//!
//! The portal/Mutter session and the EIS connection must stay alive, and the event
//! stream must be polled (resume/pause/ping). The worker parks on the shared portal
//! runtime (`pf_portal`); the calling thread only enqueues via
//! [`LibeiInjector::inject`].
//!
//! Keyboard codes are Linux evdev. The compositor supplies the keymap, and modifier keys arrive
//! as normal key events. Only committed text on GNOME uploads one ([`crate::mutter_text`]).

use super::InputInjector;
use crate::gamescope_text::TextPipe;
use crate::head_pick::{self, HeadFacts, StreamTarget};
use crate::mutter_text::{self, Bind};
use crate::plan::{Abs, MouseSpeed, Op, Plan};
use crate::scroll::{mutter_axis_calls, ScrollBackend, ScrollMapper, ScrollOp};
use crate::typed_keys::{compile, keymap_text};
use crate::{AbsoluteAnchor, Queued};
use anyhow::{anyhow, Context as _, Result};
use ashpd::desktop::{
    remote_desktop::{
        ConnectToEISOptions, DeviceType, RemoteDesktop, SelectDevicesOptions, StartOptions,
    },
    CreateSessionOptions, PersistMode,
};
use ashpd::zbus;
use punktfunk_core::input::{InputEvent, InputKind};
use reis::ei;
use reis::event::{DeviceCapability, EiEvent, EiEventConverter};
use reis::handshake::EiHandshaker;
use reis::PendingRequestResult;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::Interest;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use xkbcommon::xkb;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EiSource {
    /// xdg `RemoteDesktop` via `ashpd`. A pre-seeded grant skips the approval dialog.
    Portal,
    /// Mutter's direct `org.gnome.Mutter.RemoteDesktop` EIS. The xdg portal's `Start()`
    /// waits for an "Allow remote control?" click a headless host cannot answer.
    MutterEis,
    /// KWin's own `org.kde.KWin.EIS.RemoteDesktop` (KWin 6.1+): no portal and no grant. A
    /// KWin without it gets [`EiSource::Portal`] instead ([`kwin_lacks_eis`]).
    KwinEis,
    /// File holding the EIS socket path (gamescope's relayed `LIBEI_SOCKET`). Polled
    /// until the compositor is listening.
    SocketPathFile(std::path::PathBuf),
}

/// How long after its open the worker holds input for the first device. Mutter resumes one 4 ms
/// to 1 s after the open. Older input is stale.
const DEVICE_WAIT: Duration = Duration::from_secs(2);

/// Whether a connection is still coming up: until its first device has resumed and the server
/// has made the others, for [`DEVICE_WAIT`] at most. Input is held that long and no longer: from
/// then on an event no device takes drops.
#[derive(Clone)]
struct Startup {
    over: Arc<AtomicBool>,
    until: Instant,
}

impl Startup {
    fn new() -> Self {
        Self {
            over: Arc::default(),
            until: Instant::now() + DEVICE_WAIT,
        }
    }

    fn end(&self) {
        self.over.store(true, Ordering::Release);
    }

    fn holds(&self) -> bool {
        !self.over.load(Ordering::Acquire) && Instant::now() < self.until
    }
}

/// Hands events to the EI worker thread. Each carries its session's end flag, which the worker
/// tests again right before it injects, so a backlog never outlives its session.
pub struct LibeiInjector {
    tx: UnboundedSender<Queued>,
    typed: TypedKeys,
    startup: Startup,
}

/// [`InputInjector::typed_keys`] of the keymap in force, which the worker writes when the
/// compositor sends one or switches its layout.
type TypedKeys = Arc<Mutex<Vec<(u8, char)>>>;

impl LibeiInjector {
    pub fn open() -> Result<Self> {
        Self::open_with(EiSource::Portal)
    }

    pub fn open_with(source: EiSource) -> Result<Self> {
        let (tx, rx) = unbounded_channel::<Queued>();
        let typed = TypedKeys::default();
        let publish = typed.clone();
        let startup = Startup::new();
        let coming_up = startup.clone();
        std::thread::Builder::new()
            .name("punktfunk-libei".into())
            .spawn(move || worker(rx, source, publish, coming_up))
            .map_err(|e| anyhow!("spawn libei worker thread: {e}"))?;
        // Handshake stays off the caller's thread (the injector service's): a slow or denied
        // portal would hold up every input event. Events enqueue until a device resumes.
        Ok(Self { tx, typed, startup })
    }
}

impl InputInjector for LibeiInjector {
    /// While the connection comes up this waits for the keymap: the key is held for a device
    /// anyway, and without a keymap it would go to its US position.
    fn typed_keys(&mut self) -> Vec<(u8, char)> {
        loop {
            // Read first: a keymap that came before the startup ended is in `typed` by then.
            let coming_up = self.startup.holds() && !self.tx.is_closed();
            let typed = self.typed.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if !coming_up || !typed.is_empty() {
                return typed;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        self.inject_queued(&Queued::without_session(*event))
    }

    fn inject_queued(&mut self, queued: &Queued) -> Result<()> {
        self.tx
            .send(queued.clone())
            .map_err(|_| anyhow!("libei worker thread has exited"))
    }
}

/// Runs the EI session on this thread, raised by the [`crate::set_thread_boost`] hook: every
/// event the injector sends wakes it, and an event whose session has ended is dropped here
/// unless [`Queued::admitted`] keeps it.
fn worker(rx: UnboundedReceiver<Queued>, source: EiSource, typed: TypedKeys, startup: Startup) {
    crate::boost_this_thread();
    // Shared, never dropped (`pf_portal`): the session's bus connection reads on it until
    // the session closes.
    let rt = match pf_portal::portal_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %e, "libei: no portal runtime");
            return;
        }
    };
    rt.block_on(session_main(rx, source, typed, startup));
}

async fn session_main(
    mut rx: UnboundedReceiver<Queued>,
    source: EiSource,
    typed: TypedKeys,
    startup: Startup,
) {
    // Closing the portal session (end of fn) closes EIS. Bound setup so an unanswered
    // approval dialog cannot hang the worker.
    let relay = match &source {
        EiSource::SocketPathFile(file) => Some(file.clone()),
        _ => None,
    };
    let gamescope = relay.is_some();
    let (keepalive, context, mut events, output_hint, mutter, eis) = match tokio::time::timeout(
        Duration::from_secs(30),
        connect(source),
    )
    .await
    {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => {
            tracing::error!(error = %format!("{e:#}"), "libei: portal/EIS setup failed");
            return;
        }
        Err(_) => {
            tracing::error!(
                    "libei: EIS setup timed out (headless approval needed / kde-authorized grant not seeded / gamescope socket never appeared)"
                );
            return;
        }
    };
    tracing::info!("libei: EIS connected — awaiting devices");

    let mut state = EiState::new();
    state.typed = typed;
    if gamescope {
        // gamescope's EIS server sends no keymap. Its session was given this layout.
        state.set_keymap(system_keymap());
    }
    state.output_hint = output_hint;
    state.relay = relay;
    state.gamescope = gamescope;
    state.text_socket = eis;
    state.scroll = ScrollMapper::new(if gamescope {
        ScrollBackend::Gamescope
    } else if mutter.is_some() {
        ScrollBackend::Mutter
    } else {
        ScrollBackend::Libei
    });
    if let Some(session) = &mutter {
        if mutter_text::supported() {
            state.spare = Some(SpareKeys::new(session.clone()));
        }
    }
    state.mutter_axis = mutter.map(mutter_axis_sender);
    // 5s: a live EIS resumes a device right after handshake. Past that the socket
    // was stale — exit so InjectorService reopens instead of swallowing every event.
    let resume_deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(resume_deadline);
    let mut resumed_once = false;
    // Mutter makes all its devices in one go, the keyboard after the pointer, and reads nothing
    // meanwhile. So its answer to a sync sent at the first resume comes after the last device.
    let (answer, mut answered) = oneshot::channel::<()>();
    let mut answer = Some(answer);
    // Taken off `rx` while looking for more text, and injected before anything still on it.
    let mut ahead = VecDeque::new();
    loop {
        let held = startup.holds();
        let scroll_due = state.scroll.stop_due();
        let idle_due = state.spare_idle_due();
        tokio::select! {
            ei = events.next() => match ei {
                Some(Ok(ev)) => {
                    state.handle_ei(ev, &context);
                    if !resumed_once && state.devices.iter().any(|d| d.resumed) {
                        resumed_once = true;
                        let answer = answer.take();
                        events.sync(move || drop(answer));
                        let _ = context.flush();
                    }
                }
                Some(Err(e)) => { tracing::warn!(error = %e, "libei: event stream error"); break; }
                None => { tracing::info!("libei: EIS disconnected"); break; }
            },
            msg = next_input(&mut ahead, &mut rx), if !held => match msg {
                Some(input) if input.admitted() => {
                    if state.lacks(&input).is_some() {
                        ahead.extend(std::iter::from_fn(|| rx.try_recv().ok()));
                        let text = std::iter::once(&input).chain(&ahead);
                        let wanted: Vec<char> = text.filter_map(|q| state.lacks(q)).collect();
                        state.bind_text(&wanted, &mut events, &context).await;
                    }
                    state.inject(&input.ev, &context)
                }
                Some(_) => {}
                None => { tracing::info!("libei: injector closed — ending session"); break; }
            },
            _ = tokio::time::timeout_at(startup.until.into(), &mut answered), if held =>
                startup.end(),
            // A held finger stop whose momentum never came goes out now.
            _ = tokio::time::sleep_until(scroll_due.unwrap_or_else(Instant::now).into()),
                if scroll_due.is_some() =>
            {
                let ops = state.scroll.flush_due(Instant::now());
                state.exec_scroll(ops, &context);
            }
            _ = tokio::time::sleep_until(idle_due.unwrap_or_else(Instant::now).into()),
                if idle_due.is_some() => state.give_keyboard_back(&mut events, &context).await,
            _ = &mut resume_deadline, if !resumed_once => {
                tracing::warn!(
                    "libei: no input device resumed within 5s of connecting — treating the EIS \
                     connection as dead and reopening (stale or half-ready compositor socket)"
                );
                break;
            }
        }
    }
    // From here a send fails, so the service reopens for that event instead of losing it here.
    rx.close();
    // Mutter keeps the implicit grab of a destroyed device's held button until the
    // focused app restarts. Release before the EIS connection (and its devices) go.
    state.release_all(&context);
    if let Some(keys) = state.spare.filter(|keys| !keys.bound.is_empty()) {
        // Mutter keeps the keymap of a session that is gone.
        let _ = tokio::time::timeout(KEYMAP_BUDGET, mutter_text::reset(&keys.session)).await;
    }
    keepalive.close().await;
}

/// The next event to inject: what was looked at already, then what comes.
async fn next_input(
    ahead: &mut VecDeque<Queued>,
    rx: &mut UnboundedReceiver<Queued>,
) -> Option<Queued> {
    match ahead.pop_front() {
        Some(input) => Some(input),
        None => rx.recv().await,
    }
}

/// The EIS server's events. `reis` has a stream of them, which sleeps through a message when a
/// read before it came back empty, and keeps the answer to a sync to itself.
struct EisEvents {
    context: ei::Context,
    /// The context's own socket, to wait on.
    socket: tokio::net::UnixStream,
    converter: EiEventConverter,
}

impl EisEvents {
    async fn connect(context: &ei::Context) -> Result<Self> {
        let socket = UnixStream::from(context.as_fd().try_clone_to_owned()?);
        let socket = tokio::net::UnixStream::from_std(socket)?;
        let sender = ei::handshake::ContextType::Sender;
        let mut handshaker = EiHandshaker::new("punktfunk-host", sender);
        loop {
            let message = read_message(context, &socket).await;
            let message = message.ok_or_else(|| anyhow!("EIS disconnected"))??;
            if let Some(resp) = handshaker.handle_event(message)? {
                let converter = EiEventConverter::new(context, resp);
                let context = context.clone();
                return Ok(Self {
                    context,
                    socket,
                    converter,
                });
            }
        }
    }

    async fn next(&mut self) -> Option<Result<EiEvent>> {
        loop {
            if let Some(event) = self.converter.next_event() {
                return Some(Ok(event));
            }
            if let Err(e) = self.read().await? {
                return Some(Err(e));
            }
        }
    }

    /// One message, which may leave the converter any number of events. `None` at the end.
    async fn read(&mut self) -> Option<Result<()>> {
        let message = read_message(&self.context, &self.socket).await?;
        Some(message.and_then(|m| Ok(self.converter.handle_event(m)?)))
    }

    /// Asks the server to say when it has taken everything sent so far, and runs `done` then.
    fn sync(&mut self, done: impl FnOnce() + 'static) {
        let callback = self.converter.connection().connection().sync(1);
        self.converter
            .add_callback_handler(callback, move |_| done());
    }
}

/// The next message of `context`, whose socket is `socket`. `None` once the server has hung up.
/// Dropping the future loses nothing.
async fn read_message(
    context: &ei::Context,
    socket: &tokio::net::UnixStream,
) -> Option<Result<ei::Event>> {
    loop {
        match context.pending_event() {
            Some(PendingRequestResult::Request(event)) => return Some(Ok(event)),
            Some(PendingRequestResult::ParseError(e)) => return Some(Err(e.into())),
            // The server destroyed the object while the message was under way.
            Some(PendingRequestResult::InvalidObject(_)) => continue,
            None => {}
        }
        if let Err(e) = socket.readable().await {
            return Some(Err(e.into()));
        }
        // Reads all there is. Only a read that finds nothing says to wait for more.
        let read = socket.try_io(Interest::READABLE, || match context.read()? {
            0 => Err(ErrorKind::WouldBlock.into()),
            _ => Ok(()),
        });
        match read {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return None,
            Err(e) => return Some(Err(e.into())),
        }
    }
}

/// What holds the EIS server's session open, and how it ends. The portal session, Mutter's
/// and KWin's each ride a private connection that ends with the value; the portal one is
/// closed with `Session.Close` first, KWin's context with `disconnect(cookie)`. The relayed
/// socket has nothing to close.
enum Keepalive {
    Portal(ashpd::desktop::Session<RemoteDesktop>),
    Mutter(Box<dyn Send>),
    Kwin(zbus::Connection, i32),
    Socket,
}

impl Keepalive {
    /// Ends the session. The portal's `Session.Close` and KWin's `disconnect` are bounded so a
    /// wedged compositor cannot hang the worker's exit.
    async fn close(self) {
        match self {
            Keepalive::Portal(session) => pf_portal::close_session(session.close()).await,
            Keepalive::Mutter(conn) => drop(conn),
            Keepalive::Kwin(conn, cookie) => {
                let body = (cookie,);
                let call = conn.call_method(
                    Some(KWIN),
                    KWIN_EIS_PATH,
                    Some(KWIN_EIS),
                    "disconnect",
                    &body,
                );
                // KWin also drops the context when this connection's bus name leaves.
                let _ = tokio::time::timeout(pf_portal::CAST_CLOSE_BUDGET, call).await;
            }
            Keepalive::Socket => {}
        }
    }
}

/// Connect-step return. The keep-alive outlives the EIS connection and is closed
/// after it (see [`Keepalive`]).
type Connected = (
    Keepalive,
    ei::Context,
    EisEvents,
    // Relay-file "WxH" scale target when EIS advertises a degenerate region
    // (gamescope). `None` on the portal, Mutter and KWin, whose regions are real.
    Option<(u32, u32)>,
    // Mutter's RemoteDesktop session, which scroll goes through ([`mutter_axis_sender`]).
    Option<zbus::Proxy<'static>>,
    // gamescope's EIS socket, which names the display its input method is on.
    Option<std::path::PathBuf>,
);

async fn connect(source: EiSource) -> Result<Connected> {
    let mut eis_socket = None;
    let (keepalive, stream, output_hint, mutter) = match source {
        EiSource::Portal => {
            let (_rd, session, fd) = connect_portal().await?;
            (Keepalive::Portal(session), UnixStream::from(fd), None, None)
        }
        EiSource::MutterEis => {
            let (keepalive, session, fd) = connect_mutter().await?;
            let stream = UnixStream::from(fd);
            (Keepalive::Mutter(keepalive), stream, None, Some(session))
        }
        EiSource::KwinEis => match connect_kwin().await {
            Ok((conn, cookie, fd)) => (
                Keepalive::Kwin(conn, cookie),
                UnixStream::from(fd),
                None,
                None,
            ),
            Err(e) if kwin_lacks_eis(&e) => {
                tracing::info!(error = %e, "libei: KWin has no direct EIS, asking the RemoteDesktop portal");
                let (_rd, session, fd) = connect_portal().await?;
                (Keepalive::Portal(session), UnixStream::from(fd), None, None)
            }
            Err(e) => return Err(anyhow!("KWin EIS.RemoteDesktop.connectToEIS: {e}")),
        },
        EiSource::SocketPathFile(file) => {
            let (stream, hint, socket) = connect_socket_file(&file).await?;
            eis_socket = Some(socket);
            (Keepalive::Socket, stream, hint, None)
        }
    };
    let context = ei::Context::new(stream).map_err(|e| anyhow!("reis EI context: {e}"))?;
    // `UnixStream::connect` succeeds as soon as the path exists; a stale gamescope
    // socket never completes the EI handshake. Bound so InjectorService can reopen.
    let connect = EisEvents::connect(&context);
    let events = tokio::time::timeout(Duration::from_secs(8), connect)
        .await
        .map_err(|_| {
            anyhow!("EI handshake timed out (EIS server not responding — stale/half-ready socket?)")
        })?
        .context("EI handshake")?;
    Ok((keepalive, context, events, output_hint, mutter, eis_socket))
}

/// One task sends every `NotifyPointerAxis` in order: a stop must not pass the
/// deltas before it. Mutter accepts the call only from the session's own
/// connection, which `session` rides. Ends when the sender drops.
fn mutter_axis_sender(session: zbus::Proxy<'static>) -> UnboundedSender<(f64, f64, u32)> {
    let (tx, mut rx) = unbounded_channel::<(f64, f64, u32)>();
    tokio::spawn(async move {
        // Mutter makes the session's pointer on first use and re-enters the focused
        // surface while it does; a scroll in that gap is lost. Make it now.
        let _ = session
            .call_noreply("NotifyPointerMotionRelative", &(0.0f64, 0.0f64))
            .await;
        let mut warned = false;
        while let Some(call) = rx.recv().await {
            if let Err(e) = session.call_noreply("NotifyPointerAxis", &call).await {
                if !std::mem::replace(&mut warned, true) {
                    tracing::warn!(error = %e, "libei: scroll did not reach Mutter's NotifyPointerAxis");
                }
            }
        }
    });
    tx
}

async fn connect_portal() -> Result<(
    RemoteDesktop,
    ashpd::desktop::Session<RemoteDesktop>,
    std::os::fd::OwnedFd,
)> {
    let bus = pf_portal::session_bus()
        .await
        .map_err(|e| anyhow!("connect session D-Bus (RemoteDesktop portal): {e}"))?;
    let rd = RemoteDesktop::with_connection(bus)
        .await
        .map_err(|e| anyhow!("open RemoteDesktop portal (is xdg-desktop-portal-kde/gnome running and XDG_CURRENT_DESKTOP set?): {e}"))?;
    let session = rd
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|e| anyhow!("create RemoteDesktop session: {e}"))?;
    rd.select_devices(
        &session,
        SelectDevicesOptions::default()
            .set_devices(eis_devices())
            .set_persist_mode(PersistMode::DoNot),
    )
    .await
    .map_err(|e| anyhow!("select_devices: {e}"))?
    .response()
    .map_err(|e| anyhow!("select_devices response: {e}"))?;
    let started = rd
        .start(&session, None, StartOptions::default())
        .await
        .map_err(|e| anyhow!("start RemoteDesktop session: {e}"))?;
    let granted = started
        .response()
        .map_err(|e| anyhow!("RemoteDesktop start denied: {e}"))?;
    tracing::info!(devices = ?granted.devices(), "libei: portal granted devices");

    let fd = rd
        .connect_to_eis(&session, ConnectToEISOptions::default())
        .await
        .map_err(|e| anyhow!("connect_to_eis (RemoteDesktop portal version < 2?): {e}"))?;
    Ok((rd, session, fd))
}

/// The devices every route asks for: keyboard, pointer and touch. KWin's direct API takes the
/// same bits as the portal.
fn eis_devices() -> ashpd::enumflags2::BitFlags<DeviceType> {
    DeviceType::Keyboard | DeviceType::Pointer | DeviceType::Touchscreen
}

const KWIN: &str = "org.kde.KWin";
const KWIN_EIS_PATH: &str = "/org/kde/KWin/EIS/RemoteDesktop";
const KWIN_EIS: &str = "org.kde.KWin.EIS.RemoteDesktop";

/// EIS fd from KWin's own `connectToEIS`, with the cookie its `disconnect` takes. No portal and
/// no grant: KWin answers any unsandboxed caller. KWin keeps the context while the returned
/// connection's bus name lives.
async fn connect_kwin() -> zbus::Result<(zbus::Connection, i32, std::os::fd::OwnedFd)> {
    let conn = pf_portal::session_bus().await?;
    let devices = eis_devices().bits() as i32;
    let reply = conn
        .call_method(
            Some(KWIN),
            KWIN_EIS_PATH,
            Some(KWIN_EIS),
            "connectToEIS",
            &(devices,),
        )
        .await?;
    let (fd, cookie): (zbus::zvariant::OwnedFd, i32) = reply.body().deserialize()?;
    tracing::info!("libei: connected to KWin's direct EIS (no portal grant)");
    Ok((conn, cookie, std::os::fd::OwnedFd::from(fd)))
}

/// Whether `error` says this KWin has no direct EIS: no KWin on the bus, or one older than 6.1
/// without the object, interface or method. Any other failure is KWin's answer and stands.
fn kwin_lacks_eis(error: &zbus::Error) -> bool {
    use zbus::DBusError as _;
    let absent = |name: &str| {
        matches!(
            name,
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.UnknownObject"
                | "org.freedesktop.DBus.Error.UnknownInterface"
                | "org.freedesktop.DBus.Error.UnknownMethod"
        )
    };
    match error {
        zbus::Error::MethodError(name, ..) => absent(name.as_str()),
        zbus::Error::FDO(e) => absent(e.name().as_str()),
        _ => false,
    }
}

/// EIS fd from Mutter's direct `org.gnome.Mutter.RemoteDesktop` (`CreateSession` →
/// `Start` → `ConnectToEIS`). No portal approval. Keep-alive owns the D-Bus
/// connection + session; dropping it, and the session proxy returned beside it,
/// tears the Mutter session down and closes EIS.
async fn connect_mutter() -> Result<(Box<dyn Send>, zbus::Proxy<'static>, std::os::fd::OwnedFd)> {
    use zbus::zvariant::{OwnedObjectPath, Value};
    let conn = pf_portal::session_bus()
        .await
        .map_err(|e| anyhow!("connect session D-Bus (Mutter RemoteDesktop): {e}"))?;
    let rd = zbus::Proxy::new(
        &conn,
        "org.gnome.Mutter.RemoteDesktop",
        "/org/gnome/Mutter/RemoteDesktop",
        "org.gnome.Mutter.RemoteDesktop",
    )
    .await
    .map_err(|e| anyhow!("Mutter RemoteDesktop proxy (is gnome-shell running?): {e}"))?;
    let session_path: OwnedObjectPath = rd
        .call("CreateSession", &())
        .await
        .map_err(|e| anyhow!("Mutter RemoteDesktop.CreateSession: {e}"))?;
    let session = zbus::Proxy::new(
        &conn,
        "org.gnome.Mutter.RemoteDesktop",
        session_path,
        "org.gnome.Mutter.RemoteDesktop.Session",
    )
    .await
    .map_err(|e| anyhow!("Mutter RemoteDesktop.Session proxy: {e}"))?;
    session
        .call_method("Start", &())
        .await
        .map_err(|e| anyhow!("Mutter RemoteDesktop.Session.Start: {e}"))?;
    let options: HashMap<&str, Value> = HashMap::new();
    let fd: zbus::zvariant::OwnedFd = session
        .call("ConnectToEIS", &(options,))
        .await
        .map_err(|e| anyhow!("Mutter RemoteDesktop.Session.ConnectToEIS: {e}"))?;
    tracing::info!("libei: connected to Mutter's direct RemoteDesktop EIS (no portal approval)");
    let axis = session.clone();
    Ok((
        Box::new((conn, session)),
        axis,
        std::os::fd::OwnedFd::from(fd),
    ))
}

/// A relay file's lines: the EIS socket's name, empty until gamescope wrote it, and the
/// output's `WxH` when the host knows it.
fn parse_relay(text: &str) -> (&str, Option<(u32, u32)>) {
    let mut lines = text.lines();
    let name = lines.next().unwrap_or("").trim();
    let hint = lines.next().and_then(|l| {
        let (w, h) = l.trim().split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    });
    (name, hint)
}

/// The path of the EIS socket a relay file names. A bare name is resolved against
/// `XDG_RUNTIME_DIR`, matching libei.
fn relayed_socket(name: &str) -> Result<std::path::PathBuf> {
    if name.starts_with('/') {
        return Ok(name.into());
    }
    let runtime = pf_host_config::session::runtime_dir()
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR unset (needed to resolve EIS socket '{name}')"))?;
    Ok(std::path::Path::new(&runtime).join(name))
}

/// Poll `file` for the EIS socket path (gamescope relays `LIBEI_SOCKET` there), then
/// connect, and return the stream, the hint and that path.
/// Line 2, when present, is compositor output `WxH` — gamescope's EIS region is
/// degenerate, so geometry cannot come from the protocol. A file still empty at the
/// deadline is a gamescope built without libei: it has no EIS to connect to.
async fn connect_socket_file(
    file: &std::path::Path,
) -> Result<(UnixStream, Option<(u32, u32)>, std::path::PathBuf)> {
    // Re-read and retry: the file may still name a dead session's socket, or the
    // live one is not listening yet. Bound so a wedged compositor still errors.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut logged = String::new();
    let mut blank = false;
    loop {
        // Refuse a symlink. The file lives under `$XDG_RUNTIME_DIR` (0700), but
        // following one would connect to an attacker-chosen EIS server.
        if std::fs::symlink_metadata(file)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(anyhow!(
                "EIS relay file {} is a symlink — refusing to follow it",
                file.display()
            ));
        }
        if let Ok(s) = std::fs::read_to_string(file) {
            let (name, hint) = parse_relay(&s);
            blank = name.is_empty();
            if !name.is_empty() {
                let full = relayed_socket(name)?;
                if logged != name {
                    tracing::info!(socket = %full.display(), "libei: connecting to EIS socket");
                    logged = name.to_string();
                }
                match UnixStream::connect(&full) {
                    Ok(stream) => return Ok((stream, hint, full)),
                    // Refused: file exists, no listener yet (or a dead session).
                    // NotFound: path not created yet. Retry. Anything else is fatal.
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                        ) => {}
                    Err(e) => return Err(anyhow!("connect EIS socket {}: {e}", full.display())),
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            if blank {
                return Err(anyhow!(
                    "gamescope left {} empty: built without libei, so keyboard and mouse can't reach it",
                    file.display()
                ));
            }
            return Err(anyhow!(
                "EIS socket from {} never became connectable (gamescope not up, or its EIS crashed)",
                file.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// EI regions as [`HeadFacts`]: one per logical monitor, a `mapping_id` but no name or mode.
fn region_facts(regions: &[reis::event::Region]) -> Vec<HeadFacts<'_>> {
    regions
        .iter()
        .map(|r| HeadFacts {
            mapping_id: r.mapping_id.as_deref(),
            x: i32::try_from(r.x).unwrap_or(i32::MAX),
            y: i32::try_from(r.y).unwrap_or(i32::MAX),
            logical_w: r.width,
            logical_h: r.height,
            ..HeadFacts::default()
        })
        .collect()
}

/// Log which region absolute coordinates landed in, once per distinct region so
/// a live session is one line, not one per motion event.
fn note_abs_region(region: &reis::event::Region, anchor: Option<&AbsoluteAnchor>) {
    static LAST: std::sync::Mutex<Option<(u32, u32, u32, u32)>> = std::sync::Mutex::new(None);
    let key = (region.x, region.y, region.width, region.height);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(key) {
        return;
    }
    *last = Some(key);
    tracing::info!(
        region = %format!("{}x{}+{}+{}", region.width, region.height, region.x, region.y),
        mapping_id = ?region.mapping_id,
        anchor_origin = ?anchor.and_then(|a| a.origin),
        anchor_mapping_id = ?anchor.and_then(|a| a.mapping_id.clone()),
        "libei: absolute input maps into this output"
    );
}

struct DeviceSlot {
    device: reis::event::Device,
    /// Devices arrive paused and may pause again.
    resumed: bool,
    /// `start_emulating` issued since the last resume.
    emulating: bool,
    /// The serial of our own keymap a keyboard came with ([`mutter_text::serial_of`]).
    keymap_serial: Option<u32>,
}

/// Bound devices plus the serial and sequence the EI protocol requires.
struct EiState {
    devices: Vec<DeviceSlot>,
    last_serial: u32,
    sequence: u32,
    /// inject() count — throttle for diagnostic logging.
    injected: u64,
    /// [`InputKind`]s already logged once (first of each kind).
    seen_kinds: u32,
    /// What this connection's devices hold. Released at session end ([`EiState::release_all`]):
    /// a vanished client must not leave a latched key or Mutter's implicit grab.
    plan: Plan,
    /// Touch id currently driving the absolute pointer ([`EiState::degrade_touch`]).
    /// `None` between touches.
    degraded_touch: Option<u32>,
    /// Compositor output size (relay-file "WxH") — scale target when the device's
    /// region is degenerate. Without it the fallback is raw client pixels.
    output_hint: Option<(u32, u32)>,
    /// gamescope only: the relay file, and the capture bring-up `output_hint` was last read
    /// after ([`EiState::refresh_hint`]).
    relay: Option<std::path::PathBuf>,
    hint_generation: u64,
    /// Connected through gamescope's relayed socket, whose EIS counts scroll in clicks.
    gamescope: bool,
    /// gamescope only: it moves the pointer one pixel a count and has no speed to set while it
    /// runs. Every other compositor applies its own.
    speed: MouseSpeed,
    /// Scroll lowering; the backend inside follows the EIS source.
    scroll: ScrollMapper,
    /// Mutter only: scroll goes to the session's `NotifyPointerAxis`, never to EIS.
    mutter_axis: Option<UnboundedSender<(f64, f64, u32)>>,
    /// gamescope only: its EIS socket, beside which its input method types committed text.
    text_socket: Option<std::path::PathBuf>,
    /// That input method, opened on the first character.
    text: Option<TextPipe>,
    /// GNOME only, from Mutter 50.1: committed text on spare keys of its keymap.
    spare: Option<SpareKeys>,
    /// The compositor's keymap, its layout in force, which [`TypedKeys`] is read from, and the
    /// modifiers it has locked.
    keymap: Option<xkb::Keymap>,
    layout: u32,
    locked: u32,
    typed: TypedKeys,
}

/// Shift, Control, Alt and Meta of both sides, as evdev codes. Right Alt is AltGr.
const MODIFIERS: [u16; 8] = [42, 54, 29, 97, 56, 100, 125, 126];

/// How long a changed keymap may take to come back on a new EIS keyboard. Mutter 50.1 needs
/// about 12 ms.
const KEYMAP_BUDGET: Duration = Duration::from_millis(500);

/// After a keymap that failed, text on spare keys is dropped for this long, so a Mutter that
/// refuses holds the other input up only once.
const KEYMAP_PAUSE: Duration = Duration::from_secs(30);

/// With no text for this long the keyboard goes back to the desktop's setting: other programs
/// can read from our keymap which characters were typed.
const KEYMAP_IDLE: Duration = Duration::from_secs(10);

/// An X11 app reads the keymap when it gets to a key, not when the key was pressed. A key keeps
/// its character for this long after its press.
const KEY_READ: Duration = Duration::from_millis(50);

/// What GNOME's keymap types on spare keys ([`crate::mutter_text`]).
struct SpareKeys {
    /// Mutter's RemoteDesktop session, which takes the keymaps.
    session: zbus::Proxy<'static>,
    /// The desktop's own keymap, which ours are made from, and its spare keys.
    own: Option<(String, Vec<u16>)>,
    /// The keymap asked for last: its serial and binds.
    asked: (u32, Vec<Bind>),
    /// The binds of the keymap in force, by last use. Empty while it is the desktop's own.
    bound: Vec<Bind>,
    /// The last press of a spare key.
    pressed: Instant,
    /// No keymap is asked for before this.
    paused_until: Option<Instant>,
    warned: bool,
}

impl SpareKeys {
    fn new(session: zbus::Proxy<'static>) -> Self {
        Self {
            session,
            own: None,
            asked: (0, Vec::new()),
            bound: Vec::new(),
            pressed: Instant::now(),
            paused_until: None,
            warned: false,
        }
    }

    /// Mutter's keyboard came with keymap `text`, ours as `serial`.
    fn keymap_came(&mut self, text: &str, keymap: Option<&xkb::Keymap>, serial: Option<u32>) {
        match serial {
            Some(serial) if serial == self.asked.0 => self.bound = self.asked.1.clone(),
            // A host that was killed left it behind.
            Some(_) => {
                self.bound.clear();
                let session = self.session.clone();
                tokio::spawn(async move {
                    if let Err(e) = mutter_text::reset(&session).await {
                        tracing::warn!(error = %e, "libei: GNOME kept an earlier host's keymap");
                    }
                });
            }
            None => {
                self.bound.clear();
                self.own = keymap.map(|k| (text.to_owned(), mutter_text::spare_keys(k)));
            }
        }
    }
}

/// Last-warned unmatched anchor, so a sticky miss logs once per change rather
/// than once per pointer sample (absolute motion arrives at client frame rate).
static LAST_WARNED_ANCHOR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Warn once per distinct anchor that it names no advertised EIS region, so
/// absolute coordinates fell back to size matching. See [`head_pick::pick`].
fn warn_anchor_miss(anchor: &AbsoluteAnchor, regions: &[reis::event::Region]) {
    let key = format!("{anchor:?}");
    let mut last = LAST_WARNED_ANCHOR.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref() == Some(key.as_str()) {
        return;
    }
    *last = Some(key);
    tracing::warn!(
        ?anchor,
        regions = ?regions
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height, r.mapping_id.clone()))
            .collect::<Vec<_>>(),
        "libei: the session's absolute-coordinate anchor matches no EIS region — falling back to \
         size matching, so the pointer may land on the wrong monitor"
    );
}

/// Plausible output geometry to map normalized coordinates into. gamescope
/// advertises `(0,0,INT32_MAX,INT32_MAX)` meaning "coordinates are raw";
/// normalizing into it explodes a center tap to x≈1e9. 16384 covers real
/// multi-monitor layouts while rejecting that sentinel.
fn sane_region(r: &reis::event::Region) -> bool {
    r.width > 0 && r.height > 0 && r.width <= 16_384 && r.height <= 16_384
}

/// Execute a normalized-scroll plan on an `ei::Scroll` interface: continuous
/// and discrete deltas, stops, and the plan's own frame boundaries. Shared by
/// [`EiState::inject`] and [`EiState::exec_scroll`].
fn exec_scroll_ops(s: &ei::Scroll, dev: &ei::Device, serial: u32, ops: Vec<ScrollOp>) {
    for op in ops {
        match op {
            ScrollOp::Continuous { horizontal, value } => {
                if horizontal {
                    s.scroll(value as f32, 0.0);
                } else {
                    s.scroll(0.0, value as f32);
                }
            }
            ScrollOp::Discrete120 { horizontal, value } => {
                if horizontal {
                    s.scroll_discrete(value, 0);
                } else {
                    s.scroll_discrete(0, value);
                }
            }
            ScrollOp::Stop { horizontal, cancel } => s.scroll_stop(
                u32::from(horizontal),
                u32::from(!horizontal),
                u32::from(cancel),
            ),
            ScrollOp::Frame => dev.frame(serial, crate::monotonic_us()),
            // wlroots-only vocabulary never reaches an ei plan.
            ScrollOp::AxisSource(_) | ScrollOp::DiscreteDetents { .. } => {}
        }
    }
}

/// The layout this machine records ([`pf_host_config::layout::system_layout`]).
fn system_keymap() -> Option<xkb::Keymap> {
    let resolved = pf_host_config::layout::system_layout();
    let (rules, model, layout, variant, options) = resolved.names.as_args();
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
    xkb::Keymap::new_from_names(&ctx, rules, model, layout, variant, options, flags)
}

fn kind_bit(kind: InputKind) -> u32 {
    let i = match kind {
        InputKind::MouseMove => 0,
        InputKind::MouseMoveAbs => 1,
        InputKind::MouseButtonDown => 2,
        InputKind::MouseButtonUp => 3,
        InputKind::MouseScroll => 4,
        InputKind::KeyDown => 5,
        InputKind::KeyUp => 6,
        InputKind::TouchDown => 7,
        InputKind::TouchMove => 8,
        InputKind::TouchUp => 9,
        InputKind::GamepadButton => 10,
        InputKind::GamepadAxis => 11,
        InputKind::GamepadState => 12,
        InputKind::GamepadRemove => 13,
        InputKind::GamepadArrival => 14,
        InputKind::TextInput => 15,
        InputKind::Scroll => 16,
    };
    1 << i
}

impl EiState {
    fn new() -> Self {
        Self {
            devices: Vec::new(),
            last_serial: 0,
            sequence: 0,
            injected: 0,
            seen_kinds: 0,
            plan: Plan::default(),
            degraded_touch: None,
            output_hint: None,
            relay: None,
            hint_generation: crate::aim_generation(),
            gamescope: false,
            speed: MouseSpeed::default(),
            scroll: ScrollMapper::new(ScrollBackend::Libei),
            mutter_axis: None,
            text_socket: None,
            text: None,
            spare: None,
            keymap: None,
            layout: 0,
            locked: 0,
            typed: TypedKeys::default(),
        }
    }

    fn set_keymap(&mut self, keymap: Option<xkb::Keymap>) {
        self.keymap = keymap;
        self.publish_typed();
    }

    fn publish_typed(&self) {
        let typed = (self.keymap.as_ref())
            .map_or_else(Vec::new, |k| crate::typed_keys::typed_keys(k, self.layout));
        *self.typed.lock().unwrap_or_else(|e| e.into_inner()) = typed;
    }

    /// The key that types `c` now, and the modifier keys to hold for it. A held modifier or Caps
    /// Lock changes what the layout's own keys type, so then only a spare key will do.
    fn key_for(&self, c: char) -> Option<(u16, Vec<u16>)> {
        let (spare, keymap) = (self.spare.as_ref()?, self.keymap.as_ref()?);
        let caps = 1u32.checked_shl(keymap.mod_get_index(xkb::MOD_NAME_CAPS));
        let changed = self.locked & caps.unwrap_or(0) != 0
            || MODIFIERS.iter().any(|&key| self.plan.holds(key));
        let own = || mutter_text::own_key(keymap, self.layout, c);
        let bound = spare.bound.iter().find(|(b, _)| *b == c);
        let bound = bound.map(|&(_, key)| (key, Vec::new()));
        bound.or_else(|| own().filter(|_| !changed))
    }

    /// The character of `input` when it is text no key types now and a spare one could.
    fn lacks(&self, input: &Queued) -> Option<char> {
        let spare = self.spare.as_ref().filter(|s| s.own.is_some())?;
        let paused = spare.paused_until.is_some_and(|t| Instant::now() < t);
        if input.ev.kind != InputKind::TextInput || paused || !input.admitted() {
            return None;
        }
        let c = char::from_u32(input.ev.code).filter(|c| !c.is_control())?;
        self.key_for(c).is_none().then_some(c)
    }

    /// Put as many of `wanted` on spare keys as fit. The caller types the first.
    async fn bind_text(&mut self, wanted: &[char], events: &mut EisEvents, ctx: &ei::Context) {
        let Some(spare) = &mut self.spare else { return };
        let Some((own, keys)) = &spare.own else {
            return;
        };
        let (binds, took) = mutter_text::add_binds(&spare.bound, wanted, keys);
        let serial = spare.asked.0 + 1;
        let Some(text) = mutter_text::with_binds(own, serial, &binds) else {
            tracing::warn!("libei: couldn't write a keymap for the text");
            spare.paused_until = Some(Instant::now() + KEYMAP_PAUSE);
            return;
        };
        spare.asked = (serial, binds);
        if took {
            tokio::time::sleep_until((spare.pressed + KEY_READ).into()).await;
        }
        let changed = self.change_keymap(Some((serial, text)), events, ctx);
        if let Err(e) = changed.await {
            tracing::warn!(error = %format!("{e:#}"), "libei: GNOME did not take the text's keymap");
            if let Some(spare) = &mut self.spare {
                spare.paused_until = Some(Instant::now() + KEYMAP_PAUSE);
            }
        }
    }

    /// When the keyboard goes back to the desktop's setting. Never under a held key: the change
    /// lets go of it.
    fn spare_idle_due(&self) -> Option<Instant> {
        let spare = self.spare.as_ref().filter(|s| !s.bound.is_empty())?;
        self.plan
            .keys()
            .is_empty()
            .then(|| spare.pressed + KEYMAP_IDLE)
    }

    async fn give_keyboard_back(&mut self, events: &mut EisEvents, ctx: &ei::Context) {
        if let Err(e) = self.change_keymap(None, events, ctx).await {
            tracing::warn!(error = %format!("{e:#}"), "libei: GNOME kept the text's keymap");
            if let Some(spare) = &mut self.spare {
                spare.pressed = Instant::now();
            }
        }
    }

    /// Give Mutter our keymap `(serial, text)`, or none for the desktop's own, and wait for the
    /// keyboard that carries it. No key is lost: the server has taken every earlier one before
    /// the call, and the caller sends none until this returns. Mutter counts the old keyboard's
    /// keys as still down and ignores their next press, so held keys go up first. Modifiers go
    /// down again after; a letter would be typed twice.
    async fn change_keymap(
        &mut self,
        keymap: Option<(u32, String)>,
        events: &mut EisEvents,
        ctx: &ei::Context,
    ) -> Result<()> {
        let Some(session) = self.spare.as_ref().map(|s| s.session.clone()) else {
            return Ok(());
        };
        let held = self.plan.keys();
        for &evdev in &held {
            self.send(Op::Key { evdev, down: false }, ctx, 0, false);
        }
        let layout = self.layout;
        let serial = keymap.as_ref().map(|(serial, _)| *serial);
        let changed = async {
            let taken = Rc::new(Cell::new(false));
            let set = taken.clone();
            events.sync(move || set.set(true));
            let _ = ctx.flush();
            while !taken.get() {
                self.read_eis(events, ctx).await?;
            }
            match &keymap {
                Some((_, text)) => mutter_text::set(&session, text, layout).await?,
                None => mutter_text::reset(&session).await?,
            }
            while !self.keyboard_carries(serial) {
                self.read_eis(events, ctx).await?;
            }
            Ok(())
        };
        let changed = tokio::time::timeout(KEYMAP_BUDGET, changed).await;
        for evdev in held {
            if MODIFIERS.contains(&evdev) {
                self.send(Op::Key { evdev, down: true }, ctx, 0, false);
            }
        }
        changed.map_err(|_| anyhow!("no keyboard with it within {KEYMAP_BUDGET:?}"))?
    }

    /// Read one message of the EIS server and handle what it brought.
    async fn read_eis(&mut self, events: &mut EisEvents, ctx: &ei::Context) -> Result<()> {
        let read = events.read().await;
        read.ok_or_else(|| anyhow!("EIS disconnected"))??;
        while let Some(event) = events.converter.next_event() {
            self.handle_ei(event, ctx);
        }
        Ok(())
    }

    /// Whether a keyboard can be typed on that carries our keymap `serial`, or none of ours.
    fn keyboard_carries(&self, serial: Option<u32>) -> bool {
        let keyboard = self.device_for(DeviceCapability::Keyboard);
        keyboard.is_some_and(|idx| self.devices[idx].keymap_serial == serial)
    }

    /// Press the key that types `c`. Without one it is dropped, with one warning a connection.
    fn press_text(&mut self, c: char, ctx: &ei::Context) {
        let Some((key, held)) = self.key_for(c) else {
            let spare = self.spare.as_mut();
            if spare.is_some_and(|s| !std::mem::replace(&mut s.warned, true)) {
                tracing::warn!("libei: a character GNOME's keymap has no key for was not typed");
            }
            return;
        };
        let mut press = |evdev, down| self.send(Op::Key { evdev, down }, ctx, 0, false);
        for &evdev in &held {
            press(evdev, true);
        }
        press(key, true);
        press(key, false);
        for &evdev in held.iter().rev() {
            press(evdev, false);
        }
        let Some(spare) = &mut self.spare else { return };
        if let Some(i) = spare.bound.iter().position(|(_, k)| *k == key) {
            let used = spare.bound.remove(i);
            spare.bound.push(used);
            spare.pressed = Instant::now();
        }
    }

    /// Type `code` through gamescope's input method, or on GNOME with a key. A pipe that fails
    /// is dropped, and the next character opens a new one.
    fn type_text(&mut self, code: u32, ctx: &ei::Context) {
        let Some(c) = char::from_u32(code) else {
            return;
        };
        if self.spare.is_some() {
            return self.press_text(c, ctx);
        }
        let Some(socket) = &self.text_socket else {
            return;
        };
        let typed = match &mut self.text {
            Some(pipe) => pipe.type_char(c),
            None => TextPipe::open(socket).and_then(|mut pipe| {
                pipe.type_char(c)?;
                self.text = Some(pipe);
                Ok(())
            }),
        };
        if let Err(e) = typed {
            self.text = None;
            tracing::warn!(error = %format!("{e:#}"), "libei: gamescope did not type the text");
        }
    }

    /// Run a scroll plan where this backend scrolls: Mutter's session call, or
    /// the EIS scroll device.
    fn exec_scroll(&mut self, ops: Vec<ScrollOp>, ctx: &ei::Context) {
        if ops.is_empty() {
            return;
        }
        if let Some(tx) = &self.mutter_axis {
            for call in mutter_axis_calls(&ops) {
                let _ = tx.send(call);
            }
            return;
        }
        let Some(idx) = self.device_for(DeviceCapability::Scroll) else {
            return;
        };
        let dev = self.devices[idx].device.device().clone();
        self.ensure_emulating(idx, &dev);
        if let Some(s) = self.devices[idx].device.interface::<ei::Scroll>() {
            exec_scroll_ops(&s, &dev, self.last_serial, ops);
            let _ = ctx.flush();
        }
    }

    /// Send the plan's releases so the compositor sees key-up / button-up / touch-up before
    /// devices disappear.
    fn release_all(&mut self, ctx: &ei::Context) {
        // A degraded touch's left button is in the plan. Clear the primary-finger latch too, or
        // the next session's first TouchDown reads as a second finger and is ignored.
        self.degraded_touch = None;
        let ups = self.plan.release();
        // A scroll gesture still open ends cancelled, or its kinetic tail
        // outlives the session.
        let scroll_ops = self.scroll.cancel_all();
        if ups.is_empty() && scroll_ops.is_empty() {
            return;
        }
        tracing::info!(
            held = ups.len(),
            "libei: releasing input still held at session end"
        );
        for op in ups {
            self.send(op, ctx, 0, true);
        }
        self.exec_scroll(scroll_ops, ctx);
    }

    fn handle_ei(&mut self, ev: EiEvent, ctx: &ei::Context) {
        match ev {
            EiEvent::SeatAdded(e) => {
                e.seat.bind_capabilities(
                    DeviceCapability::Pointer
                        | DeviceCapability::PointerAbsolute
                        | DeviceCapability::Keyboard
                        | DeviceCapability::Scroll
                        | DeviceCapability::Button
                        | DeviceCapability::Touch,
                );
                let _ = ctx.flush();
            }
            EiEvent::DeviceAdded(e) => {
                tracing::info!(device = ?e.device.name(), ty = ?e.device.device_type(), "libei: device added");
                let mut keymap_serial = None;
                if let Some(sent) = e.device.keymap() {
                    let fd = sent.fd.try_clone().ok();
                    let text = fd.and_then(|fd| keymap_text(fd, sent.size));
                    let keymap = text.as_deref().and_then(compile);
                    if let (Some(spare), Some(text)) = (&mut self.spare, &text) {
                        keymap_serial = mutter_text::serial_of(text);
                        spare.keymap_came(text, keymap.as_ref(), keymap_serial);
                    }
                    self.set_keymap(keymap);
                }
                self.devices.push(DeviceSlot {
                    device: e.device,
                    keymap_serial,
                    resumed: false,
                    emulating: false,
                });
            }
            EiEvent::DeviceRemoved(e) => {
                self.devices.retain(|d| d.device != e.device);
            }
            EiEvent::DeviceResumed(e) => {
                self.last_serial = e.serial;
                if let Some(d) = self.devices.iter_mut().find(|d| d.device == e.device) {
                    d.resumed = true;
                    d.emulating = false; // must re-issue start_emulating after a resume
                }
                let dev = &e.device;
                tracing::info!(
                    name = ?dev.name(),
                    pointer = dev.has_capability(DeviceCapability::Pointer),
                    pointer_abs = dev.has_capability(DeviceCapability::PointerAbsolute),
                    keyboard = dev.has_capability(DeviceCapability::Keyboard),
                    button = dev.has_capability(DeviceCapability::Button),
                    scroll = dev.has_capability(DeviceCapability::Scroll),
                    // One region per logical monitor; `abs_point` picks per event.
                    // Log them so a mis-mapped pointer is diagnosable from the journal.
                    regions = ?dev
                        .regions()
                        .iter()
                        .map(|r| format!("{}x{}+{}+{}", r.width, r.height, r.x, r.y))
                        .collect::<Vec<_>>(),
                    "libei: device RESUMED (now emittable)"
                );
            }
            EiEvent::DevicePaused(e) => {
                if let Some(d) = self.devices.iter_mut().find(|d| d.device == e.device) {
                    d.resumed = false;
                    d.emulating = false;
                }
            }
            // Server reports resulting modifier/group state; we do not set it.
            EiEvent::KeyboardModifiers(e) => {
                self.last_serial = e.serial;
                self.locked = e.locked;
                if self.layout != e.group {
                    self.layout = e.group;
                    self.publish_typed();
                }
            }
            _ => {}
        }
    }

    fn device_for(&self, cap: DeviceCapability) -> Option<usize> {
        self.devices
            .iter()
            .position(|d| d.resumed && d.device.has_capability(cap))
    }

    fn ensure_emulating(&mut self, idx: usize, dev: &ei::Device) {
        if !self.devices[idx].emulating {
            dev.start_emulating(self.last_serial, self.sequence);
            self.sequence = self.sequence.wrapping_add(1);
            self.devices[idx].emulating = true;
        }
    }

    /// Degrade touch to a single-finger absolute pointer when EIS has no
    /// touchscreen device (gamescope / headless KWin). Down = abs-move + left
    /// press, move = abs-move, up = left release, via [`EiState::inject`] so
    /// region mapping, held-state, and [`EiState::release_all`] apply. Later
    /// fingers are ignored — a pointer has no second contact.
    fn degrade_touch(&mut self, ev: &InputEvent, ctx: &ei::Context) {
        const GS_BUTTON_LEFT: u32 = 1;
        match ev.kind {
            InputKind::TouchDown => {
                if self.degraded_touch.is_some() {
                    return; // secondary finger — single-pointer degradation
                }
                self.degraded_touch = Some(ev.code);
                static NOTED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !NOTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::info!(
                        "compositor's EIS has no touchscreen device — degrading touch to a \
                         single-finger absolute pointer (tap = left click; multi-touch \
                         gestures unavailable)"
                    );
                }
                self.inject(
                    &InputEvent {
                        kind: InputKind::MouseMoveAbs,
                        ..*ev
                    },
                    ctx,
                );
                self.inject(
                    &InputEvent {
                        kind: InputKind::MouseButtonDown,
                        code: GS_BUTTON_LEFT,
                        ..*ev
                    },
                    ctx,
                );
            }
            InputKind::TouchMove if self.degraded_touch == Some(ev.code) => {
                self.inject(
                    &InputEvent {
                        kind: InputKind::MouseMoveAbs,
                        ..*ev
                    },
                    ctx,
                );
            }
            InputKind::TouchUp if self.degraded_touch == Some(ev.code) => {
                self.degraded_touch = None;
                self.inject(
                    &InputEvent {
                        kind: InputKind::MouseButtonUp,
                        code: GS_BUTTON_LEFT,
                        ..*ev
                    },
                    ctx,
                );
            }
            _ => {}
        }
    }

    fn inject(&mut self, ev: &InputEvent, ctx: &ei::Context) {
        // No ei_touchscreen but an absolute pointer exists → degrade rather than
        // drop. Per event, not latched: a touchscreen appearing later takes over.
        if matches!(
            ev.kind,
            InputKind::TouchDown | InputKind::TouchMove | InputKind::TouchUp
        ) && self.device_for(DeviceCapability::Touch).is_none()
            && self.device_for(DeviceCapability::PointerAbsolute).is_some()
        {
            self.degrade_touch(ev, ctx);
            return;
        }
        self.injected += 1;
        let n = self.injected;
        let bit = kind_bit(ev.kind);
        let first = self.seen_kinds & bit == 0;
        self.seen_kinds |= bit;
        let loud = first || n <= 5 || n % 600 == 0;
        if matches!(ev.kind, InputKind::MouseScroll | InputKind::Scroll) {
            self.inject_scroll(ev, ctx, n, loud);
            return;
        }
        let ev = if self.gamescope {
            // Read for each event: a changed speed applies during the stream.
            let percent = pf_host_config::seat_defaults::mouse_speed();
            let Some(ev) = self.speed.scale(ev, percent) else {
                return;
            };
            ev
        } else {
            *ev
        };
        if let Some(op) = self.plan.step(&ev) {
            self.send(op, ctx, n, loud);
        }
    }

    /// Legacy and normalized scroll share the mapper, through Mutter's session call or on the
    /// EIS scroll device. The plan carries ei's framing rules: a Begin-cancel gets its own
    /// frame and a stop never shares one with a nonzero delta.
    fn inject_scroll(&mut self, ev: &InputEvent, ctx: &ei::Context, n: u64, loud: bool) {
        if self.mutter_axis.is_some() {
            let ops = self.scroll.plan(ev);
            self.exec_scroll(ops, ctx);
            return;
        }
        let Some(idx) = self.device_for(DeviceCapability::Scroll) else {
            self.drop_without_device(DeviceCapability::Scroll, n, loud);
            return;
        };
        let dev = self.devices[idx].device.device().clone();
        self.ensure_emulating(idx, &dev);
        if let Some(s) = self.devices[idx].device.interface::<ei::Scroll>() {
            exec_scroll_ops(&s, &dev, self.last_serial, self.scroll.plan(ev));
        }
        self.flush(ctx, loud);
        if loud {
            tracing::debug!(n, kind = ?ev.kind, idx, "libei: emitted");
        }
    }

    /// Emit `op` on the first resumed device with its capability, sampled by `loud`. Text
    /// goes to gamescope's input method.
    fn send(&mut self, op: Op, ctx: &ei::Context, n: u64, loud: bool) {
        if let Op::Text(code) = op {
            self.type_text(code, ctx);
            return;
        }
        let Some(cap) = capability_for(&op) else {
            return;
        };
        let Some(idx) = self.device_for(cap) else {
            self.drop_without_device(cap, n, loud);
            return;
        };
        let emitted = self.emit(idx, op);
        self.flush(ctx, loud);
        if loud {
            tracing::debug!(n, ?op, idx, emitted, "libei: emitted");
        }
    }

    fn flush(&self, ctx: &ei::Context, loud: bool) {
        if let Err(e) = ctx.flush() {
            // Dead EIS fails flush on every event (mouse-move = 100s/s); same
            // `loud` sampler as the sibling warns.
            if loud {
                tracing::warn!(error = %e, "libei: ctx.flush failed");
            }
        }
    }

    /// Report an event no resumed device can take, sampled by `loud`. Touch also warns once:
    /// the portal may grant a touchscreen that EIS never creates.
    fn drop_without_device(&self, cap: DeviceCapability, n: u64, loud: bool) {
        if loud {
            tracing::warn!(
                n,
                ?cap,
                devices = self.devices.len(),
                resumed = self.devices.iter().filter(|d| d.resumed).count(),
                "libei: dropped event — no resumed device exposes this capability"
            );
        }
        if cap == DeviceCapability::Touch {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    "touch received but the compositor's EIS exposed no touchscreen device — \
                     touch is dropped (KWin's libei may not implement ei_touchscreen yet; \
                     gamescope / a newer compositor may)"
                );
            }
        }
    }

    /// [`abs_point`] with the stream target of the sample's screen and the output hint.
    fn map_abs(&self, regions: &[reis::event::Region], abs: &Abs) -> (f32, f32) {
        abs_point(
            regions,
            &crate::stream_target_for(abs.screen),
            self.output_hint,
            abs,
        )
    }

    /// Read the output's size again after each capture bring-up. A gamescope resized in place
    /// keeps this connection, and its relay file then names the new size. A file that names
    /// another gamescope's socket says nothing of this one.
    fn refresh_hint(&mut self) {
        let Some(file) = &self.relay else { return };
        let generation = crate::aim_generation();
        if std::mem::replace(&mut self.hint_generation, generation) == generation {
            return;
        }
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let (name, hint) = parse_relay(&text);
        if !name.is_empty() && relayed_socket(name).ok() == self.text_socket {
            self.output_hint = hint;
        }
    }

    /// Emit `op` on device `idx` in its own frame. `false` when the device lacks the interface.
    fn emit(&mut self, idx: usize, op: Op) -> bool {
        let dev = self.devices[idx].device.device().clone();
        self.ensure_emulating(idx, &dev);
        self.refresh_hint();

        let mut emitted = true;
        let slot = &self.devices[idx].device;
        match op {
            Op::Motion { dx, dy } => match slot.interface::<ei::Pointer>() {
                Some(p) => p.motion_relative(dx as f32, dy as f32),
                None => emitted = false,
            },
            Op::Absolute(abs) => match slot.interface::<ei::PointerAbsolute>() {
                Some(p) => {
                    let (x, y) = self.map_abs(slot.regions(), &abs);
                    p.motion_absolute(x, y);
                }
                None => emitted = false,
            },
            Op::Button { evdev, down } => match slot.interface::<ei::Button>() {
                Some(b) => {
                    let st = if down {
                        ei::button::ButtonState::Press
                    } else {
                        ei::button::ButtonState::Released
                    };
                    b.button(evdev, st);
                }
                None => emitted = false,
            },
            Op::Key { evdev, down } => match slot.interface::<ei::Keyboard>() {
                Some(k) => {
                    let st = if down {
                        ei::keyboard::KeyState::Press
                    } else {
                        ei::keyboard::KeyState::Released
                    };
                    k.key(evdev.into(), st);
                }
                None => emitted = false,
            },
            // One event = one frame: ei_touchscreen forbids down/motion/up sharing one.
            Op::TouchDown { id, at } | Op::TouchMove { id, at } => {
                match slot.interface::<ei::Touchscreen>() {
                    Some(t) => {
                        let (x, y) = self.map_abs(slot.regions(), &at);
                        if matches!(op, Op::TouchDown { .. }) {
                            t.down(id, x, y);
                        } else {
                            t.motion(id, x, y);
                        }
                    }
                    None => emitted = false,
                }
            }
            Op::TouchUp { id } => match slot.interface::<ei::Touchscreen>() {
                Some(t) => t.up(id),
                None => emitted = false,
            },
            Op::Text(_) => emitted = false,
        }

        if emitted {
            dev.frame(self.last_serial, crate::monotonic_us());
        }
        emitted
    }
}

/// The EI capability `op` needs. `None` for committed text, which no EIS device types:
/// gamescope's goes to its input method ([`EiState::type_text`]).
fn capability_for(op: &Op) -> Option<DeviceCapability> {
    Some(match op {
        Op::Motion { .. } => DeviceCapability::Pointer,
        Op::Absolute(_) => DeviceCapability::PointerAbsolute,
        Op::Button { .. } => DeviceCapability::Button,
        Op::Key { .. } => DeviceCapability::Keyboard,
        Op::TouchDown { .. } | Op::TouchMove { .. } | Op::TouchUp { .. } => DeviceCapability::Touch,
        Op::Text(_) => return None,
    })
}

/// Where an absolute sample (pointer or touch) lands in compositor space.
///
/// The normalized position maps into the region [`head_pick::pick`] names, else the first
/// region: EI must name one. [`sane_region`] rejects gamescope's INT32_MAX "raw" region,
/// where a center tap would become x≈1e9. Without a usable region it scales into the
/// relay-file output `hint`, then passes raw client pixels. An anchor that names no region
/// warns once ([`warn_anchor_miss`]).
fn abs_point(
    regions: &[reis::event::Region],
    target: &StreamTarget,
    hint: Option<(u32, u32)>,
    abs: &Abs,
) -> (f32, f32) {
    let (nx, ny) = abs.normalized();
    let (nx, ny) = (nx as f32, ny as f32);
    let heads = region_facts(regions);
    let anchor = target.anchor.as_ref();
    if let Some(a) = anchor.filter(|a| !head_pick::anchor_matches(&heads, a)) {
        warn_anchor_miss(a, regions);
    }
    let picked = head_pick::pick(&heads, target, Some((abs.w, abs.h)))
        .map(|i| &regions[i])
        .or_else(|| regions.first());
    match picked.filter(|r| sane_region(r)) {
        Some(region) => {
            note_abs_region(region, anchor);
            (
                region.x as f32 + nx * region.width as f32,
                region.y as f32 + ny * region.height as f32,
            )
        }
        None => match hint {
            Some((ow, oh)) => (nx * ow as f32, ny * oh as f32),
            None => (abs.x as f32, abs.y as f32),
        },
    }
}

#[cfg(test)]
#[path = "libei_reopen_tests.rs"]
mod reopen_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x: u32, y: u32, w: u32, h: u32, mapping_id: Option<&str>) -> reis::event::Region {
        reis::event::Region {
            x,
            y,
            width: w,
            height: h,
            scale: 1.0,
            mapping_id: mapping_id.map(str::to_string),
        }
    }

    /// Pointer and touch share one ladder: the picked region, else the output hint, else
    /// raw client pixels.
    #[test]
    fn an_absolute_sample_maps_into_the_region_then_the_hint_then_raw_pixels() {
        let abs = Abs {
            x: 960,
            y: 540,
            w: 1920,
            h: 1080,
            screen: 0,
        };
        let none = StreamTarget::default();
        let head = [region(1920, 0, 3840, 2160, None)];
        assert_eq!(abs_point(&head, &none, None, &abs), (3840.0, 1080.0));
        // No region matches: EI must name one, so the first takes it.
        let unmatched = [
            region(0, 0, 1000, 1000, None),
            region(1000, 0, 640, 200, None),
        ];
        assert_eq!(abs_point(&unmatched, &none, None, &abs), (500.0, 500.0));
        // gamescope's "raw" sentinel is no region to normalize into.
        let raw = [region(0, 0, i32::MAX as u32, i32::MAX as u32, None)];
        assert_eq!(
            abs_point(&raw, &none, Some((1280, 800)), &abs),
            (640.0, 400.0)
        );
        assert_eq!(abs_point(&raw, &none, None, &abs), (960.0, 540.0));
    }

    /// A gamescope resized in place names its new size in the relay file, and the next sample
    /// after the capture came back scales to it. Another gamescope's file changes nothing.
    #[test]
    fn a_capture_bring_up_reads_the_output_size_again() {
        let file = std::env::temp_dir().join(format!("pf-relay-hint-{}", std::process::id()));
        let mut state = EiState::new();
        state.relay = Some(file.clone());
        state.text_socket = Some("/run/gs-ei".into());
        state.output_hint = Some((1920, 1080));
        let mut after_bring_up = |text: &str| {
            std::fs::write(&file, text).unwrap();
            crate::publish_aim(true, |_| {});
            state.refresh_hint();
            state.output_hint
        };
        assert_eq!(after_bring_up("/run/gs-ei\n1280x800"), Some((1280, 800)));
        assert_eq!(after_bring_up("/run/other\n640x480"), Some((1280, 800)));
        assert_eq!(after_bring_up(""), Some((1280, 800)));
        let _ = std::fs::remove_file(&file);
    }

    /// Only a KWin that lacks the direct API sends input through the portal: any other refusal
    /// is KWin's answer and fails the connect.
    #[test]
    fn only_a_kwin_without_direct_eis_falls_back_to_the_portal() {
        let reply = |name: &'static str| {
            let call = zbus::Message::method_call("/", "connectToEIS")
                .and_then(|call| call.build(&()))
                .expect("a method call");
            let name = zbus::names::ErrorName::from_static_str(name).expect("an error name");
            zbus::Error::MethodError(name.into(), None, call)
        };
        for absent in [
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "org.freedesktop.DBus.Error.UnknownObject",
            "org.freedesktop.DBus.Error.UnknownInterface",
            "org.freedesktop.DBus.Error.UnknownMethod",
        ] {
            assert!(kwin_lacks_eis(&reply(absent)), "{absent}");
        }
        for refused in [
            "org.freedesktop.DBus.Error.AccessDenied",
            "org.freedesktop.DBus.Error.Failed",
            "org.kde.KWin.EIS.Error",
        ] {
            assert!(!kwin_lacks_eis(&reply(refused)), "{refused}");
        }
        let fdo = |e| zbus::Error::FDO(Box::new(e));
        assert!(kwin_lacks_eis(&fdo(zbus::fdo::Error::UnknownObject(
            "/org/kde/KWin/EIS/RemoteDesktop".into()
        ))));
        assert!(!kwin_lacks_eis(&fdo(zbus::fdo::Error::AccessDenied(
            "no".into()
        ))));
        let closed = std::io::Error::other("closed");
        assert!(!kwin_lacks_eis(&zbus::Error::InputOutput(closed.into())));
    }

    /// An empty anchor is the same as none — callers may build one unconditionally.
    #[test]
    fn an_empty_anchor_is_dropped_by_the_setter() {
        crate::set_absolute_anchor(Some(AbsoluteAnchor::default()));
        assert_eq!(crate::absolute_anchor(), None);
        crate::set_absolute_anchor(Some(AbsoluteAnchor {
            origin: Some((1920, 0)),
            mapping_id: None,
        }));
        assert_eq!(crate::absolute_anchor().unwrap().origin, Some((1920, 0)));
        crate::set_absolute_anchor(None);
        assert_eq!(crate::absolute_anchor(), None);
    }
}
