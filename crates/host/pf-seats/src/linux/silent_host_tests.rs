//! A seat's host that is alive and answers nothing: what the supervisor says of it, and what a
//! start of its seat does. The unit is `systemctl show`'s answer from [`fake`]; the host is a real
//! process that holds the management port and never accepts.

use super::*;
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::process::{Child, Command};
use std::time::Duration;

/// A process of this user that holds a listening socket and never accepts from it. The kernel
/// completes each connect all the same.
struct SilentHost {
    child: Child,
    port: u16,
}

impl SilentHost {
    fn start() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let child = Command::new("sleep")
            .arg("120")
            .stdin(OwnedFd::from(socket))
            .spawn()
            .unwrap();
        Self { child, port }
    }

    /// Whether a connect succeeds and a request then goes unanswered.
    fn is_silent(&self) -> bool {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let wait = Some(Duration::from_millis(500));
        stream.set_read_timeout(wait).unwrap();
        stream.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
        let unanswered = stream.read(&mut [0; 1]).unwrap_err().kind();
        matches!(unanswered, ErrorKind::WouldBlock | ErrorKind::TimedOut)
    }
}

impl Drop for SilentHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A silent host's seat reads as running, and each start of it answers running at once. The
/// host's process and its unit are left as they are.
#[test]
fn a_seat_whose_host_is_silent_reads_as_running_and_a_start_leaves_it() {
    let temp = tempfile::tempdir().unwrap();
    let (box_dir, state) = (temp.path().join("box"), temp.path().join("state"));
    std::fs::create_dir_all(&box_dir).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    layout::ensure_layout(&state).unwrap();
    std::fs::write(box_dir.join("punktfunk1-paired.json"), "{\"clients\":[]}").unwrap();
    let backend = LinuxBackend::detached(&box_dir, &state);

    let mut host = SilentHost::start();
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    let seat = Seat {
        pq_fingerprint: None,
        id: SeatId::parse("0123456789abcdef0123456789abcd11").unwrap(),
        name: "Desk".into(),
        account: "pfsilent".into(),
        display_slot: 12,
        native_port: 9779,
        mgmt_port: host.port,
        autostart: false,
        runtime: RuntimeStatus::stopped(),
        kind: RowKind::linux_person(uid),
        fingerprint: None,
        lent: Vec::new(),
    };
    let passwd = format!(
        "pfsilent:x:{uid}:{gid}::{}:/bin/sh\n",
        temp.path().display()
    );
    let _fake = fake::install(move |program, args| match (program, args) {
        ("getent", ["passwd", ..]) => (0, passwd.clone()),
        ("systemctl", ["show", ..]) => (
            0,
            "ActiveState=active\nSubState=running\nResult=success\n".into(),
        ),
        _ => (0, String::new()),
    });

    assert!(host.is_silent());
    assert_eq!(backend.status(&seat).unwrap(), RuntimeStatus::running());
    for _ in 0..2 {
        assert_eq!(backend.start(&seat).unwrap(), RuntimeStatus::running());
    }
    assert!(host.is_silent());
    assert!(host.child.try_wait().unwrap().is_none(), "the same process");
    let changes: Vec<_> = fake::calls()
        .into_iter()
        .filter(|call| call.starts_with("systemctl ") && !call.starts_with("systemctl show"))
        .collect();
    assert_eq!(changes, Vec::<String>::new(), "nothing asked of the unit");
}
