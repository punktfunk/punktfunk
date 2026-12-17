//! The update check in a process that has set up no TLS of its own, as a console with no host
//! yet. The check runs in a child process, because the TLS provider belongs to the whole process.
#![cfg(desktop)]

use std::net::TcpListener;
use std::process::Command;

const CHILD: &str = "PF_UPDATE_CHECK_CHILD";

#[test]
fn a_check_brings_its_own_tls_provider() {
    if std::env::var_os(CHILD).is_some() {
        let status = pf_client_core::update::check("0.1.0");
        assert!(status.error.is_some() && !status.update_available);
        return;
    }
    let feed = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("https://{}", feed.local_addr().unwrap());
    // Every connection closes at once, so the handshake fails without a wait.
    std::thread::spawn(move || feed.incoming().for_each(drop));
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_check_brings_its_own_tls_provider"])
        .env(CHILD, "1")
        .env("PUNKTFUNK_UPDATE_FEED", base)
        .status()
        .unwrap();
    assert!(child.success());
}
