//! A seat's host that is alive and answers nothing: what a start of its seat does, and what
//! leaves it alone. The hosts are real: a stopped-dead one is a process that holds the management
//! port and never accepts, a working one a thread that answers. systemd is [`fake`], which plays
//! the runner too: its `kill` ends the host and starts the next one on the port.
//!
//! One test needs root, because it hands the port to another user and writes under `/run`.

use super::silent_host::{ask_runner, end_desk_host};
use super::*;
use crate::ipc::Command as Request;
use crate::model::CreateSeat;
use std::cell::{Cell, RefCell};
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::fs::fchown;
use std::process::{Child, Command};
use std::rc::Rc;

const QUIT_TO_THE_RUNNER: &str =
    "systemctl kill --kill-who=main --signal=QUIT punktfunk-seat@pfsilent.service";

/// A listener of `uid` on `port`, or on a free port for 0.
fn listener(port: u16, uid: u32) -> TcpListener {
    let socket = TcpListener::bind(("127.0.0.1", port)).unwrap();
    fchown(&socket, Some(uid), None).unwrap();
    socket
}

/// A process that holds a listening socket and never accepts from it. The kernel completes each
/// connect all the same.
struct SilentHost(Child);

impl SilentHost {
    fn on(socket: TcpListener) -> Self {
        let child = Command::new("sleep")
            .arg("120")
            .stdin(OwnedFd::from(socket))
            .spawn()
            .unwrap();
        Self(child)
    }

    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }

    fn alive(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for SilentHost {
    fn drop(&mut self) {
        self.end();
    }
}

/// A host that works, but for the first `silent` connects it takes and never answers. It answers
/// every read on every later one until the test process ends.
fn working_host(socket: TcpListener, silent: usize) {
    std::thread::spawn(move || {
        let mut unanswered = Vec::new();
        for stream in socket.incoming() {
            let mut stream = stream.unwrap();
            if unanswered.len() < silent {
                unanswered.push(stream);
                continue;
            }
            std::thread::spawn(move || {
                while stream.read(&mut [0; 64]).is_ok_and(|n| n > 0) {
                    let _ = stream.write_all(b"!");
                }
            });
        }
    });
}

/// Whether a request on `stream` is answered.
fn answered(mut stream: &TcpStream) -> bool {
    let wait = Some(Duration::from_millis(500));
    stream.set_read_timeout(wait).unwrap();
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    match stream.read(&mut [0; 1]) {
        Ok(n) => n == 1,
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => false,
        Err(e) => panic!("{e}"),
    }
}

fn answers(port: u16) -> bool {
    answered(&TcpStream::connect(("127.0.0.1", port)).unwrap())
}

struct Rig {
    temp: tempfile::TempDir,
    backend: LinuxBackend,
    seat: Seat,
    uid: u32,
}

/// The row of `uid`'s account `pfsilent`, whose host listens on `port`. The supervisor's own
/// starts are over.
fn rig(kind: RowKind, uid: u32, port: u16) -> Rig {
    let temp = tempfile::tempdir().unwrap();
    let (box_dir, state) = (temp.path().join("box"), temp.path().join("state"));
    std::fs::create_dir_all(&box_dir).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    layout::ensure_layout(&state).unwrap();
    std::fs::write(box_dir.join("punktfunk1-paired.json"), "{\"clients\":[]}").unwrap();
    let backend = LinuxBackend::detached(&box_dir, &state);
    backend.startup_over();
    let seat = Seat {
        pq_fingerprint: None,
        id: SeatId::parse("0123456789abcdef0123456789abcd11").unwrap(),
        name: "Desk".into(),
        account: "pfsilent".into(),
        display_slot: 12,
        native_port: 9779,
        mgmt_port: port,
        autostart: false,
        runtime: RuntimeStatus::stopped(),
        kind,
        fingerprint: None,
        lent: Vec::new(),
    };
    Rig {
        temp,
        backend,
        seat,
        uid,
    }
}

impl Rig {
    /// A person's row on this user's account: its warm start needs no root.
    fn person(port: u16) -> Self {
        let uid = rustix::process::getuid().as_raw();
        rig(RowKind::linux_person(uid), uid, port)
    }

    /// The machine with the row's unit up. `systemctl kill`, the system's or the user's, runs
    /// `kill`; the owner's own host has the process id `main_pid`.
    fn machine(&self, main_pid: String, kill: impl Fn() + 'static) -> fake::Installed {
        let (uid, home) = (self.uid, self.temp.path().display());
        let passwd = format!("pfsilent:x:{uid}:{uid}::{home}:/bin/sh\n");
        fake::install(move |program, args| match (program, args) {
            ("getent", ["passwd", ..]) => (0, passwd.clone()),
            ("setpriv", args) if args.contains(&"show") => (0, format!("{main_pid}\n")),
            ("systemctl", ["show", ..]) => (
                0,
                "ActiveState=active\nSubState=running\nResult=success\n".into(),
            ),
            (_, args) if args.contains(&"kill") => {
                kill();
                (0, String::new())
            }
            _ => (0, String::new()),
        })
    }
}

/// The calls that change a unit, the system's or the user's.
fn changes() -> Vec<String> {
    fake::calls()
        .into_iter()
        .filter(|call| call.contains("systemctl ") && !call.contains(" show "))
        .collect()
}

/// A silent host on a port of its own.
fn silent_host() -> (Rc<RefCell<SilentHost>>, u16) {
    let socket = listener(0, rustix::process::getuid().as_raw());
    let port = socket.local_addr().unwrap().port();
    (Rc::new(RefCell::new(SilentHost::on(socket))), port)
}

/// What starts a host again: ends `host`, then a working one of `uid` listens a moment later.
fn restarts(host: &Rc<RefCell<SilentHost>>, port: u16, uid: u32) -> impl Fn() + 'static {
    let host = Rc::clone(host);
    move || {
        host.borrow_mut().end();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            working_host(listener(port, uid), 0);
        });
    }
}

/// A start of a seat whose host is silent has the runner end that host, and answers running once
/// the next one listens.
#[test]
fn a_start_ends_a_silent_host_and_waits_for_the_next() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), restarts(&host, port, rig.uid));

    assert!(!answers(port));
    let started = rig.backend.start(&rig.seat).unwrap();
    assert_eq!(started, RuntimeStatus::running());
    assert!(!host.borrow_mut().alive());
    assert!(answers(port), "the next host listens by then");
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER]);
}

/// A device that joins a person's session has its silent host restarted too, once: the next
/// device finds a host that answers.
#[test]
fn a_device_that_joins_restarts_a_silent_host_once() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), restarts(&host, port, rig.uid));

    for _ in 0..2 {
        let joined = rig.backend.open(&rig.seat, Opening::default()).unwrap();
        assert_eq!(joined, RuntimeStatus::running());
        assert!(answers(port), "the next host listens by then");
    }
    assert!(!host.borrow_mut().alive());
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER]);
}

/// A join onto a silent host that never ends fails like a start and stops nothing.
#[test]
fn a_join_fails_when_a_silent_host_never_ends() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});
    let joined = rig.backend.open(&rig.seat, Opening::default());
    assert_eq!(joined.unwrap_err().code, "start_timeout");
    assert!(host.borrow_mut().alive());
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER; 6]);
}

/// A join whose session ends with the silent host fails at once and stops nothing itself.
#[test]
fn a_join_fails_when_no_next_host_comes() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let ended = Rc::new(Cell::new(false));
    let passwd = format!("pfsilent:x:{0}:{0}::/:/bin/sh\n", rig.uid);
    let _fake = fake::install(move |program, args| match (program, args) {
        ("getent", ["passwd", ..]) => (0, passwd.clone()),
        ("systemctl", ["show", ..]) if ended.get() => (0, "ActiveState=failed\n".into()),
        ("systemctl", ["show", ..]) => (0, "ActiveState=active\n".into()),
        ("systemctl", ["kill", ..]) => {
            host.borrow_mut().end();
            ended.set(true);
            (0, String::new())
        }
        _ => (0, String::new()),
    });
    let joined = rig.backend.open(&rig.seat, Opening::default());
    assert_eq!(joined.unwrap_err().code, "seat_exited");
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER]);
}

/// The runner leaves a host under 30 seconds old alone, so the start asks again. A host that
/// ends at the last of the six requests still makes a start that worked.
#[test]
fn a_start_asks_again_while_the_runner_leaves_a_young_host() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let (left_alone, restart) = (Cell::new(5), restarts(&host, port, rig.uid));
    let _fake = rig.machine(String::new(), move || match left_alone.get() {
        0 => restart(),
        n => left_alone.set(n - 1),
    });

    let started = rig.backend.start(&rig.seat).unwrap();
    assert_eq!(started, RuntimeStatus::running());
    assert!(answers(port));
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER; 6]);
}

/// A host that never ends fails the start, after a time that outlasts the runner's 30 seconds.
/// The unit is not stopped: the desktop in it is the player's.
#[test]
fn a_start_fails_when_a_silent_host_never_ends() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});

    let failed = rig.backend.start(&rig.seat).unwrap_err();
    assert_eq!(failed.code, "start_timeout", "{failed}");
    assert!(host.borrow_mut().alive());
    assert_eq!(changes(), [QUIT_TO_THE_RUNNER; 6]);
}

/// One answer in any of the three tries is a healthy host.
#[test]
fn a_host_that_answers_the_last_try_is_left_alone() {
    let uid = rustix::process::getuid().as_raw();
    let socket = listener(0, uid);
    let port = socket.local_addr().unwrap().port();
    working_host(socket, 2);
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});

    let started = rig.backend.start(&rig.seat).unwrap();
    assert_eq!(started, RuntimeStatus::running());
    assert_eq!(changes(), Vec::<String>::new());
}

/// Starts of a seat whose host works, and devices that join it, ask nothing of its unit, and a
/// stream on that host goes on.
#[test]
fn a_start_leaves_a_working_host_and_its_stream() {
    let uid = rustix::process::getuid().as_raw();
    let socket = listener(0, uid);
    let port = socket.local_addr().unwrap().port();
    working_host(socket, 0);
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    assert!(answered(&stream));
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});

    for _ in 0..3 {
        let started = rig.backend.start(&rig.seat).unwrap();
        assert_eq!(started, RuntimeStatus::running());
        let joined = rig.backend.open(&rig.seat, Opening::default()).unwrap();
        assert_eq!(joined, RuntimeStatus::running());
        assert!(answered(&stream));
    }
    assert_eq!(changes(), Vec::<String>::new());
}

/// Reading a silent host's seat leaves the host, and so does a start the supervisor makes for
/// itself when it comes up. Both say running, as its unit is.
#[test]
fn only_a_start_someone_asked_for_ends_a_silent_host() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});
    let running = RuntimeStatus::running();
    assert_eq!(rig.backend.status(&rig.seat).unwrap(), running);
    rig.backend.reconcile(&rig.seat, &running);

    rig.backend
        .inner
        .startup_over
        .store(false, Ordering::SeqCst);
    assert_eq!(rig.backend.start(&rig.seat).unwrap(), running);
    assert!(host.borrow_mut().alive());
    assert_eq!(changes(), Vec::<String>::new());
}

/// Records the order of the starts and of the word that the supervisor's own are over.
#[derive(Default)]
struct Order(Mutex<Vec<String>>);

impl PlatformBackend for Order {
    fn provision(&self, _seat: &Seat) -> Result<(), BackendError> {
        Ok(())
    }
    fn start(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        self.0.lock().unwrap().push(seat.account.clone());
        Ok(RuntimeStatus::running())
    }
    fn startup_over(&self) {
        self.0.lock().unwrap().push("over".into());
    }
    fn stop(&self, _seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Ok(RuntimeStatus::stopped())
    }
    fn remove(&self, _seat: &Seat) -> Result<(), BackendError> {
        Ok(())
    }
    fn status(&self, _seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Ok(RuntimeStatus::running())
    }
}

/// The supervisor starts every autostart seat before it says its own starts are over.
#[test]
fn the_supervisor_s_own_starts_come_before_startup_is_over() {
    let temp = tempfile::tempdir().unwrap();
    let service = SeatService::open(temp.path(), Order::default()).unwrap();
    for account in ["pf-one", "pf-two"] {
        let create = CreateSeat {
            name: account.into(),
            account: account.into(),
            autostart: true,
        };
        service.dispatch(Request::Create(create)).unwrap();
    }
    service.backend().0.lock().unwrap().clear();
    service.reconcile_startup().unwrap();
    let order = service.backend().0.lock().unwrap().clone();
    assert_eq!(order, ["pf-one", "pf-two", "over"]);
}

/// `systemctl --user` as the row's user, as the supervisor runs it.
fn user_call(uid: u32, args: &str) -> String {
    format!(
        "setpriv --reuid {uid} --regid {uid} --init-groups env XDG_RUNTIME_DIR=/run/user/{uid} \
         systemctl --user {args}"
    )
}

/// A host in its user's login at the machine ends only when it is known to be 30 seconds old.
/// This test's own child is younger, process 1 is older, and 0 is no process.
#[test]
fn a_host_at_the_desk_ends_only_once_it_is_old_enough() {
    let (host, port) = silent_host();
    let rig = Rig::person(port);
    let kill = user_call(
        rig.uid,
        "kill --kill-who=main --signal=KILL punktfunk-any.service",
    );
    let young = host.borrow().0.id().to_string();
    for (pid, expected) in [
        (young, vec![]),
        ("0".into(), vec![]),
        ("1".into(), vec![kill]),
    ] {
        let _fake = rig.machine(pid.clone(), || {});
        end_desk_host(&rig.seat, "punktfunk-any.service").unwrap();
        assert_eq!(changes(), expected, "{pid}");
    }
}

/// A stop asked for while a start waits on a silent host ends that wait: nothing more is asked.
#[test]
fn a_stop_ends_the_wait_on_a_silent_host() {
    let (_host, port) = silent_host();
    let rig = Rig::person(port);
    let _fake = rig.machine(String::new(), || {});
    let asked = rig.backend.stops(&rig.seat.id);
    rig.backend.ask_stop(&rig.seat.id);
    rig.backend
        .end_silent_host(&rig.seat, asked, ask_runner)
        .unwrap();
    assert_eq!(changes(), Vec::<String>::new());
}

/// A start of the owner's row with the owner at the machine ends their own host when it is
/// silent, then waits for the next.
#[test]
#[ignore = "needs root: hands the port to the owner and writes under /run"]
fn the_owner_s_start_at_the_desk_ends_their_silent_host() {
    let uid = 59_950;
    let socket = listener(0, uid);
    let port = socket.local_addr().unwrap().port();
    let host = Rc::new(RefCell::new(SilentHost::on(socket)));
    let rig = rig(RowKind::owner(), uid, port);
    std::fs::write(rig.temp.path().join("state/owner"), "pfsilent\n").unwrap();
    let restart = restarts(&host, port, uid);
    let passwd = format!(
        "pfsilent:x:{uid}:{uid}::{}:/bin/sh\n",
        rig.temp.path().display()
    );
    let _fake = fake::install(move |program, args| match (program, args) {
        ("getent", ["passwd", ..]) => (0, passwd.clone()),
        ("getent", _) => (2, String::new()),
        ("loginctl", ["list-sessions", ..]) => (0, "7 1 pfsilent seat0 tty2\n".into()),
        ("loginctl", _) => (
            0,
            "Id=7\nName=pfsilent\nSeat=seat0\nClass=user\nRemote=no\nState=active\n".into(),
        ),
        ("systemctl", ["show", ..]) => (0, "ActiveState=inactive\nSubState=dead\n".into()),
        ("setpriv", args) if args.contains(&"show") => (0, "1\n".into()),
        (_, args) if args.contains(&"kill") => {
            restart();
            (0, String::new())
        }
        _ => (0, String::new()),
    });

    let started = rig.backend.start(&rig.seat);
    let asked = changes();
    let _ = std::fs::remove_file(session::env_path("pfsilent"));
    let _ = std::fs::remove_dir_all(session::dropin_dir("pfsilent"));

    assert_eq!(started.unwrap(), RuntimeStatus::running());
    assert!(!host.borrow_mut().alive());
    let kill = user_call(
        uid,
        "kill --kill-who=main --signal=KILL punktfunk-host.service",
    );
    let ended = asked.iter().position(|call| *call == kill);
    let start = asked.iter().position(|call| call.contains(" start "));
    assert!(ended.is_some() && ended < start, "{asked:?}");
}
