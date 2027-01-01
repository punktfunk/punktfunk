//! The opening of a session whose rate the host's rule decides: a train of packets the client
//! times, sent while the pipeline builds, and no video until its report. Video starts after a
//! pause ([`super::pause`]) in the same way.

use crate::native::abr::{Decided, Recorder};
use crate::send_pacing::HandOff;
use punktfunk_core::session::Session;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Longest the video waits for the train's report, from when the train left.
const HOLD: Duration = Duration::from_micros(punktfunk_core::abr::frame_rule::TRAIN_WAIT_US as u64);

/// Sends the train on a bound data plane that carries no video now. Does nothing for a session
/// with no `decided`.
pub(in crate::native) fn send(
    session: &mut Session,
    record: Option<&Recorder>,
    decided: Option<&Decided>,
) {
    let Some(decided) = decided else {
        return;
    };
    let before = session.stats().bytes_sent;
    let start = Instant::now();
    let (packets, refused) = match session.submit_train(super::now_ns()) {
        Ok((offered, refused)) => (offered as usize, refused as usize),
        Err(error) => return tracing::warn!(?error, "train not sent"),
    };
    decided.train_left(start);
    if let Some(record) = record {
        let bytes = session.stats().bytes_sent - before;
        let calls = (start, Instant::now());
        let mut hand_off = HandOff::default();
        hand_off.add(None, calls, bytes as usize, (packets, packets - refused));
        record.train(&hand_off);
    }
}

/// Waits, once the pipeline is ready, until the rule decided on the train's report, [`HOLD`] passed
/// since the train left or `stop` is set. The caller starts the video after: no frame is encoded
/// before, so none leaves late, and the first is an IDR at the rate decided. Returns at once for a
/// session with no train out.
pub(super) fn wait(decided: Option<&Decided>, stop: &AtomicBool) {
    let Some((decided, left)) = decided.and_then(|d| d.train_out().map(|left| (d, left))) else {
        return;
    };
    let ready = Instant::now();
    while !decided.opened() && !stop.load(Ordering::SeqCst) && left.elapsed() < HOLD {
        std::thread::sleep(Duration::from_millis(1));
    }
    tracing::info!(
        held_ms = ready.elapsed().as_millis() as u64,
        reported = decided.opened(),
        target_kbps = decided.ask_kbps(),
        pace_kbps = decided.pace_kbps(),
        "video starts after the train"
    );
}

/// Measures the link anew before video leaves again: a pause may have been long, and the client
/// on another network since. `leave` has the send thread send the train, and is not called for a
/// session with no `decided`, which goes on at the rate it had.
pub(super) fn again(decided: Option<&Decided>, stop: &AtomicBool, leave: impl FnOnce() -> bool) {
    let Some(decided) = decided else {
        return;
    };
    decided.measure_again();
    if leave() {
        wait(Some(decided), stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::config::{Config, Role};
    use punktfunk_core::session::MediaV2;
    use punktfunk_core::transport::{loopback_pair, LoopbackTransport, Transport};

    const MS: Duration = Duration::from_millis(1);

    /// How long the video waited behind a pipeline that took `build`, and the packets that left
    /// before it.
    fn held(decided: Option<&Decided>, build: Duration, stop: bool) -> (Duration, usize) {
        let (host_tp, client_tp): (LoopbackTransport, _) = loopback_pair(0, 0);
        let config = Config::defaults(Role::Host);
        let mut session = Session::new(config, MediaV2::default(), Box::new(host_tp)).unwrap();
        send(&mut session, None, decided);
        std::thread::sleep(build);
        let ready = Instant::now();
        wait(decided, &AtomicBool::new(stop));
        let held = ready.elapsed();
        let left = std::iter::from_fn(|| client_tp.recv().unwrap()).count();
        (held, left)
    }

    #[test]
    fn the_video_waits_only_the_rest_of_the_hold() {
        const TRAIN: usize = 32;
        // No report: the build counts against the hold, and one longer than it adds nothing.
        let silent = Decided::default();
        let (time, left) = held(Some(&silent), Duration::ZERO, false);
        assert!(time > HOLD / 2, "{time:?}");
        assert_eq!(left, TRAIN, "nothing but the train");
        let half = Decided::default();
        let (time, _) = held(Some(&half), HOLD / 2, false);
        assert!(time < HOLD * 3 / 4, "{time:?}");
        let slow = Decided::default();
        assert!(held(Some(&slow), HOLD, false).0 < HOLD / 2);

        // A report during the build adds nothing. One after it ends the wait.
        for build in [50 * MS, Duration::ZERO] {
            let answered = Decided::default();
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(30 * MS);
                    answered.set(14_000, 25_000);
                });
                let (time, left) = held(Some(&answered), build, false);
                assert!(answered.opened(), "the report ended the wait");
                assert!(time < HOLD / 2, "{build:?}: {time:?}");
                assert_eq!(left, TRAIN);
            });
        }

        let stopped = Decided::default();
        let (time, _) = held(Some(&stopped), Duration::ZERO, true);
        assert!(time < HOLD / 2, "the session ended");
        assert_eq!(
            held(None, Duration::ZERO, false).1,
            0,
            "the client's controller asks"
        );
    }
}
