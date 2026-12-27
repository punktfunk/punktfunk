//! What the host sees of a drag on the desktop this runs in, for a test of a compositor.
//!
//! Puts the covers of `pf_clipboard::dragout` up at once, as a session does for a device
//! that asks. Prints `mapped`, then `files` with the dragged files' URIs once a drag is
//! over a cover, `settled` after each end, and `gone` when the covers are down. Reads the
//! end to name from its input, a line each: `back`, `taken` or `dropped`.

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use pf_clipboard::dragout::{Covers, Seen};
    use punktfunk_core::quic::{DRAG_BACK, DRAG_DROPPED, DRAG_TAKEN};
    use tokio::sync::mpsc::error::TryRecvError;

    let mut covers = Covers::map()?;
    let (named, ends) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let end = match line.trim() {
                "back" => DRAG_BACK,
                "taken" => DRAG_TAKEN,
                "dropped" => DRAG_DROPPED,
                _ => continue,
            };
            if named.send(end).is_err() {
                break;
            }
        }
    });
    loop {
        match covers.seen.try_recv() {
            Ok(Seen::Mapped) => println!("mapped"),
            Ok(Seen::Files(list)) => {
                let uris: Vec<&str> = std::str::from_utf8(&list)
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect();
                println!("files {}", uris.join(" "));
            }
            Ok(Seen::Settled) => println!("settled"),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        if let Ok(end) = ends.try_recv() {
            covers.end(end);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    println!("gone");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
