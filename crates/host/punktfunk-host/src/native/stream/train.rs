//! The opening of a session whose rate the host's rule decides: a train of packets the client
//! times, and no video until its report.

use crate::native::abr::{Decided, Recorder};
use crate::send_pacing::HandOff;
use punktfunk_core::session::Session;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Longest the video waits for the train's report, on this thread's own clock.
const HOLD: Duration = Duration::from_micros(punktfunk_core::abr::frame_rule::TRAIN_WAIT_US as u64);

/// Sends the opening train on a bound data plane that carries nothing yet, and returns once the
/// rule decided on its report, [`HOLD`] passed or `stop` is set. The caller starts the video after:
/// no frame is encoded before, so none leaves late, and the first is an IDR at the rate decided.
/// Does nothing for a session with no `decided`.
pub(super) fn open(
    session: &mut Session,
    record: Option<&Recorder>,
    decided: Option<&Decided>,
    stop: &AtomicBool,
) {
    let Some(decided) = decided else {
        return;
    };
    let before = session.stats().bytes_sent;
    let start = Instant::now();
    let (packets, refused) = match session.submit_train(super::now_ns()) {
        Ok((offered, refused)) => (offered as usize, refused as usize),
        Err(error) => return tracing::warn!(?error, "opening train not sent"),
    };
    if let Some(record) = record {
        let bytes = session.stats().bytes_sent - before;
        let calls = (start, Instant::now());
        let mut hand_off = HandOff::default();
        hand_off.add(None, calls, bytes as usize, (packets, packets - refused));
        record.train(&hand_off);
    }
    while !decided.opened() && !stop.load(Ordering::SeqCst) && start.elapsed() < HOLD {
        std::thread::sleep(Duration::from_millis(1));
    }
    tracing::info!(
        held_ms = start.elapsed().as_millis() as u64,
        reported = decided.opened(),
        target_kbps = decided.target_kbps(),
        pace_kbps = decided.pace_kbps(),
        "opening train sent, video held for its report"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::config::{Config, Role};
    use punktfunk_core::session::MediaV2;
    use punktfunk_core::transport::{loopback_pair, LoopbackTransport, Transport};

    /// How long `open` held the video, and the packets that left meanwhile.
    fn held(decided: Option<&Decided>, stop: bool) -> (Duration, usize) {
        let (host_tp, client_tp): (LoopbackTransport, _) = loopback_pair(0, 0);
        let config = Config::defaults(Role::Host);
        let mut session = Session::new(config, MediaV2::default(), Box::new(host_tp)).unwrap();
        let start = Instant::now();
        open(&mut session, None, decided, &AtomicBool::new(stop));
        let held = start.elapsed();
        let left = std::iter::from_fn(|| client_tp.recv().unwrap()).count();
        (held, left)
    }

    #[test]
    fn the_video_waits_for_the_report_and_no_longer_than_the_hold() {
        const TRAIN: usize = 32;
        let silent = Decided::default();
        let (time, left) = held(Some(&silent), false);
        assert!(time >= HOLD, "{time:?}");
        assert_eq!(left, TRAIN, "nothing but the train");

        let answered = Decided::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                answered.set(14_000, 25_000);
            });
            let (time, left) = held(Some(&answered), false);
            assert!(
                (Duration::from_millis(30)..HOLD).contains(&time),
                "{time:?}"
            );
            assert_eq!(left, TRAIN);
        });

        assert!(held(Some(&silent), true).0 < HOLD, "the session ended");
        assert_eq!(held(None, false).1, 0, "the client's controller asks");
    }
}
