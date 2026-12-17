//! The update check in a process that has set up no TLS of its own, as a console with no host
//! yet. One test: the TLS provider and the environment belong to the whole process.
#![cfg(desktop)]

use std::net::TcpListener;

#[test]
fn a_check_brings_its_own_tls_provider() {
    let feed = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("https://{}", feed.local_addr().unwrap());
    // Every connection closes at once, so the handshake fails without a wait.
    std::thread::spawn(move || feed.incoming().for_each(drop));
    // SAFETY: the thread above only accepts connections; nothing else reads the environment.
    unsafe { std::env::set_var("PUNKTFUNK_UPDATE_FEED", base) };

    let status = pf_client_core::update::check("0.1.0");
    assert!(status.error.is_some() && !status.update_available);
}
