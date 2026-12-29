//! The worker against an EIS server that hangs up and whose devices resume late, as Mutter's do
//! when the lock screen goes up between two streams.

use super::*;
use crate::InjectorService;
use reis::eis;
use reis::handshake::EisHandshaker;
use reis::request::{DeviceCapability as Cap, EisRequest, EisRequestConverter};
use std::sync::atomic::AtomicU32;
use std::thread::sleep;

const MS: Duration = Duration::from_millis(1);
const VK_A: u32 = 0x41;
const VK_B: u32 = 0x42;
const VK_C: u32 = 0x43;
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_C: u32 = 46;

/// A key the server took, by evdev code, and whether it went down.
type Took = (u32, bool);

/// A device, and the milliseconds the server takes to make it.
type Late = (Cap, u64);

/// An EIS server on its own socket, and the relay file that names it.
struct Server {
    listener: eis::Listener,
    relay: std::path::PathBuf,
}

impl Server {
    fn new() -> Server {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let at = std::env::temp_dir().join(format!("pf-eis-{}-{n}", std::process::id()));
        let listener = eis::Listener::bind(&at).expect("bind the EIS socket");
        let relay = at.with_extension("relay");
        std::fs::write(&relay, at.to_str().expect("a UTF-8 path")).expect("write the relay file");
        Server { listener, relay }
    }

    /// Serve one connection until it took `count` keys and 200 ms more, then hang up. Like
    /// Mutter it makes all of `devices` in the bind and reads nothing meanwhile. Every key it
    /// took, and how long after the bind the last one came.
    fn serve(&self, devices: &[Late], count: usize) -> (Vec<Took>, Duration) {
        let over = Instant::now() + Duration::from_secs(8);
        let context = loop {
            if let Some(context) = self.listener.accept().expect("accept") {
                break context;
            }
            assert!(Instant::now() < over, "no connection");
            sleep(MS);
        };
        let mut handshaker = EisHandshaker::new(&context, 1);
        let mut converter: Option<EisRequestConverter> = None;
        let mut took = Vec::new();
        let (mut bound, mut last) = (None, Duration::ZERO);
        let mut end = over;
        while Instant::now() < end {
            let _ = context.read();
            while let Some(PendingRequestResult::Request(request)) = context.pending_request() {
                let Some(converter) = &mut converter else {
                    if let Some(resp) = handshaker.handle_request(request).expect("handshake") {
                        let new = EisRequestConverter::new(&context, resp, 1);
                        let caps = devices.iter().map(|(cap, _)| *cap).collect();
                        let _ = new.handle().add_seat(Some("seat"), caps);
                        converter = Some(new);
                    }
                    continue;
                };
                converter.handle_request(request).expect("a request");
                while let Some(request) = converter.next_request() {
                    match request {
                        EisRequest::Bind(bind) => {
                            bound = Some(Instant::now());
                            for &(cap, late) in devices {
                                sleep(Duration::from_millis(late));
                                let kind = eis::device::DeviceType::Virtual;
                                let device = bind.seat.add_device(None, kind, cap.into(), |_| {});
                                device.resumed();
                                let _ = context.flush();
                            }
                        }
                        EisRequest::KeyboardKey(k) => {
                            took.push((k.key, k.state == eis::keyboard::KeyState::Press));
                            last = bound.map_or(last, |at| at.elapsed());
                        }
                        _ => {}
                    }
                }
            }
            let _ = context.flush();
            if bound.is_some() && took.len() >= count {
                end = end.min(Instant::now() + 200 * MS);
            }
            sleep(MS);
        }
        let both = rustix::net::Shutdown::Both;
        rustix::net::shutdown(&context, both).expect("hang up");
        (took, last)
    }

    fn injector(&self) -> LibeiInjector {
        let source = EiSource::SocketPathFile(self.relay.clone());
        LibeiInjector::open_with(source).expect("open the injector")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.relay);
    }
}

fn ev(kind: InputKind, code: u32) -> InputEvent {
    InputEvent {
        kind,
        _pad: [0; 3],
        code,
        x: 10,
        y: 10,
        flags: (100 << 16) | 100,
    }
}

fn tap(vk: u32) -> [Queued; 2] {
    [InputKind::KeyDown, InputKind::KeyUp].map(|kind| Queued::without_session(ev(kind, vk)))
}

impl LibeiInjector {
    fn tap(&mut self, vk: u32) {
        for q in tap(vk) {
            self.inject_queued(&q).expect("the worker runs");
        }
    }
}

/// The server hangs up between two streams. The keys that find the worker gone are typed on the
/// next connection, each once and in order, though the pointer is there before the keyboard.
#[test]
fn no_key_is_lost_to_a_server_that_hung_up() {
    let server = Server::new();
    let service = InjectorService::start_at(server.relay.clone());
    let send = |vk| {
        for q in tap(vk) {
            service.sender().send(q).expect("the service runs");
        }
    };
    let devices = [(Cap::Pointer, 0), (Cap::Keyboard, 150)];
    send(VK_A);
    let (took, _) = server.serve(&devices, 2);
    assert_eq!(took, [(KEY_A, true), (KEY_A, false)]);
    // The next stream comes later than the reopen backoff.
    sleep(Duration::from_secs(2));
    send(VK_B);
    send(VK_C);
    let (took, _) = server.serve(&devices, 4);
    let want = [(KEY_B, true), (KEY_B, false), (KEY_C, true), (KEY_C, false)];
    assert_eq!(took, want);
}

/// A key held for its device is dropped with its session, and its release alone types nothing.
#[test]
fn a_held_key_does_not_outlive_its_session() {
    let server = Server::new();
    let mut injector = server.injector();
    let ended = Arc::new(AtomicBool::new(false));
    for kind in [InputKind::KeyDown, InputKind::KeyUp] {
        let q = Queued::of_session(ev(kind, VK_A), &ended);
        injector.inject_queued(&q).expect("the worker runs");
    }
    injector.tap(VK_B);
    let ends = std::thread::spawn(move || {
        sleep(100 * MS);
        ended.store(true, Ordering::SeqCst);
    });
    let (took, _) = server.serve(&[(Cap::Keyboard, 700)], 2);
    ends.join().unwrap();
    assert_eq!(took, [(KEY_B, true), (KEY_B, false)]);
}

/// Once a device has resumed, an event no device takes drops at once: the key behind it is not
/// held, although the connection is younger than [`DEVICE_WAIT`].
#[test]
fn an_event_without_a_device_holds_nothing_once_one_resumed() {
    let server = Server::new();
    let mut injector = server.injector();
    let sent = std::thread::spawn(move || {
        sleep(300 * MS);
        injector.inject(&ev(InputKind::MouseMoveAbs, 0)).unwrap();
        injector.tap(VK_A);
        injector
    });
    let (took, last) = server.serve(&[(Cap::Pointer, 0), (Cap::Keyboard, 0)], 2);
    drop(sent.join().unwrap());
    assert_eq!(took, [(KEY_A, true), (KEY_A, false)]);
    assert!(last < DEVICE_WAIT / 2, "{last:?}");
}

/// A key older than [`DEVICE_WAIT`] when the first device resumes is not typed.
#[test]
fn a_key_is_held_for_a_bounded_time() {
    let server = Server::new();
    let mut injector = server.injector();
    injector.tap(VK_A);
    let sent = std::thread::spawn(move || {
        sleep(DEVICE_WAIT + 1000 * MS);
        injector.tap(VK_B);
        injector
    });
    let late = DEVICE_WAIT.as_millis() as u64 + 400;
    let (took, _) = server.serve(&[(Cap::Keyboard, late)], 2);
    drop(sent.join().unwrap());
    assert_eq!(took, [(KEY_B, true), (KEY_B, false)]);
}

/// Where no keymap comes, a key named by character waits no longer than for the first device.
#[test]
fn typed_keys_stops_waiting_once_a_device_resumed() {
    let server = Server::new();
    let mut injector = server.injector();
    // The worker writes to the list it was given, so no keymap ever comes to this one.
    injector.typed = TypedKeys::default();
    let asked = std::thread::spawn(move || {
        let since = Instant::now();
        let asked = (injector.typed_keys(), since.elapsed());
        injector.tap(VK_A);
        (asked, injector)
    });
    // It hangs up after the key, so not before the answer.
    server.serve(&[(Cap::Pointer, 50), (Cap::Keyboard, 0)], 2);
    let ((typed, waited), _injector) = asked.join().unwrap();
    assert!(typed.is_empty() && waited < DEVICE_WAIT / 2, "{waited:?}");
}

/// A server that never answers holds a key named by character for [`DEVICE_WAIT`] at most.
#[test]
fn typed_keys_gives_up_on_a_silent_server() {
    let server = Server::new();
    let mut injector = server.injector();
    let since = Instant::now();
    assert!(injector.typed_keys().is_empty());
    assert!(since.elapsed() < DEVICE_WAIT * 2);
}

/// A key named by character is placed by the keymap, which the worker has only once it is
/// connected.
#[test]
fn typed_keys_waits_for_the_keymap_of_a_new_connection() {
    if system_keymap().is_none() {
        eprintln!("no xkb data on this box — skipped");
        return;
    }
    let server = Server::new();
    let mut injector = server.injector();
    let asked = std::thread::spawn(move || injector.typed_keys());
    server.serve(&[(Cap::Keyboard, 0)], 0);
    assert!(!asked.join().unwrap().is_empty());
}
