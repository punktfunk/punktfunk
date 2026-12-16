//! Wall-clock skew: the connect-time handshake ([`clock_sync`]), the NTP-style offset
//! estimator ([`clock_offset_ns`]), the mid-stream re-sync state machine
//! ([`ClockResync`]), and the drift carried between re-syncs ([`SkewModel`]).

use super::{ClockEcho, ClockProbe};
use std::collections::VecDeque;
use std::time::Instant;

/// NTP offset (host minus client, ns) and RTT from `(t1, t2, t3, t4)` samples.
/// Picks the **minimum-RTT** sample: least queuing, and it drops the first
/// round's host-setup latency. Add the offset to a client timestamp for host time.
pub fn clock_offset_ns(samples: &[(u64, u64, u64, u64)]) -> Option<(i64, u64)> {
    samples
        .iter()
        .map(|&(t1, t2, t3, t4)| {
            let rtt = ((t4 as i128 - t1 as i128) - (t3 as i128 - t2 as i128)).max(0) as u64;
            let offset = (((t2 as i128 - t1 as i128) + (t3 as i128 - t4 as i128)) / 2) as i64;
            (offset, rtt)
        })
        .min_by_key(|&(_, rtt)| rtt)
}

/// Connect-time [`clock_sync`] result.
pub struct ClockSkew {
    /// Host minus client, ns. Add to a client timestamp to express it in host time.
    pub offset_ns: i64,
    /// RTT of the min-RTT sample, ns — not the last round.
    pub rtt_ns: u64,
    /// Probe rounds the host answered (may be fewer than eight if it went silent).
    pub rounds: usize,
}

/// Client-side skew handshake: `ROUNDS` [`ClockProbe`]/[`ClockEcho`] round-trips.
/// `None` if the host never answers (pre-skew host) — caller assumes a shared
/// clock. Each round is bounded so a silent host cannot wedge session start.
/// Any other message the host sends meanwhile goes back on `recv` for the control task;
/// past a bounded number of them the rounds end, so what is held stays small.
///
/// The native client's pump runs it once at connect, before the control task takes the stream;
/// [`ClockResync`] repeats the rounds mid-stream. Needs the feature for its runtime; the
/// [`ClockProbe`]/[`ClockEcho`] codecs above do not.
#[cfg(feature = "quic")]
pub async fn clock_sync<W, R>(
    send: &mut W,
    recv: &mut super::v2::io::FrameReader<R>,
) -> Option<ClockSkew>
where
    W: tokio::io::AsyncWrite + Unpin,
    R: tokio::io::AsyncRead + Unpin,
{
    use super::v2::{io, msg::decode};
    use std::time::Duration;
    const ROUNDS: usize = 8;
    // What the rounds set aside before they give up. A host sends a handful of messages here;
    // one that floods the stream ends the sync and is read by the control task from then on.
    const ASIDE_FRAMES: usize = 64;
    const ASIDE_BYTES: usize = 1 << 20;
    let read_timeout = Duration::from_secs(2);
    let mut samples: Vec<(u64, u64, u64, u64)> = Vec::with_capacity(ROUNDS);
    let mut aside = Vec::new();
    let mut aside_bytes = 0usize;
    'rounds: for _ in 0..ROUNDS {
        let t1 = wall_clock_ns();
        if io::send(send, &ClockProbe { t1_ns: t1 }).await.is_err() {
            break;
        }
        let deadline = tokio::time::Instant::now() + read_timeout;
        let echo = loop {
            match tokio::time::timeout_at(deadline, recv.read_frame()).await {
                Ok(Ok((ty, body))) => match decode::<ClockEcho>(ty, &body) {
                    Ok(e) => break e,
                    Err(_) => {
                        aside_bytes += body.len();
                        aside.push((ty, body));
                        if aside.len() > ASIDE_FRAMES || aside_bytes > ASIDE_BYTES {
                            break 'rounds;
                        }
                    }
                },
                _ => break 'rounds, // timeout / stream error: pre-skew host
            }
        };
        samples.push((echo.t1_ns, echo.t2_ns, echo.t3_ns, wall_clock_ns()));
    }
    for msg in aside {
        recv.hold(msg);
    }
    clock_offset_ns(&samples).map(|(offset_ns, rtt_ns)| ClockSkew {
        offset_ns,
        rtt_ns,
        rounds: samples.len(),
    })
}

/// Unix-epoch ns (`CLOCK_REALTIME`). Not monotonic: steps and slew are what
/// the handshake measures, and they are the same basis the host stamps `pts_ns` with.
pub fn wall_clock_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Next action for the driver after [`ClockResync::on_echo`].
#[derive(Debug, PartialEq, Eq)]
pub enum ResyncStep {
    /// Stale echo (previous batch) or no batch in flight.
    Idle,
    /// Recorded; wait the inter-round gap, then stamp + send [`ClockResync::next_probe`].
    /// Space the rounds so the batch samples several video-burst phases — eight
    /// back-to-back rounds fit in one ~6 ms burst and all read the same instant.
    MoreRounds,
    /// Batch complete: min-RTT estimate, per [`clock_offset_ns`].
    Done { offset_ns: i64, rtt_ns: u64 },
}

/// Mid-stream 8-round [`clock_sync`] as a state machine the control `select!`
/// can drive without blocking. Echoes interleave with other traffic; rounds
/// match on echoed `t1`. Post-connect drift otherwise corrupts jump-to-live
/// and ABR delay; the disarm heuristic is the last backstop.
pub struct ClockResync {
    /// `t1` of the in-flight probe; `None` = idle. A mismatched echo is stale.
    pending_t1: Option<u64>,
    samples: Vec<(u64, u64, u64, u64)>,
}

impl ClockResync {
    /// Same round count as connect-time [`clock_sync`].
    pub const ROUNDS: usize = 8;

    pub fn new() -> ClockResync {
        ClockResync {
            pending_t1: None,
            samples: Vec::with_capacity(Self::ROUNDS),
        }
    }

    /// Start a batch, abandoning any in-flight one — its late echoes will not
    /// match `pending_t1`. Probe is stamped `now_ns`.
    pub fn begin(&mut self, now_ns: u64) -> ClockProbe {
        self.samples.clear();
        self.next_probe(now_ns)
    }

    /// Stamp the next probe at send time (`now_ns`) so the inter-round gap is
    /// not counted in RTT. Call after [`ResyncStep::MoreRounds`].
    pub fn next_probe(&mut self, now_ns: u64) -> ClockProbe {
        self.pending_t1 = Some(now_ns);
        ClockProbe { t1_ns: now_ns }
    }

    /// Inbound echo; `now_ns` is this round's `t4`.
    pub fn on_echo(&mut self, echo: &ClockEcho, now_ns: u64) -> ResyncStep {
        if self.pending_t1 != Some(echo.t1_ns) {
            return ResyncStep::Idle; // stale / unsolicited
        }
        self.samples
            .push((echo.t1_ns, echo.t2_ns, echo.t3_ns, now_ns));
        // Clear until the driver arms the next round — a duplicate echo must
        // not double-record.
        self.pending_t1 = None;
        if self.samples.len() < Self::ROUNDS {
            return ResyncStep::MoreRounds;
        }
        match clock_offset_ns(&self.samples) {
            Some((offset_ns, rtt_ns)) => ResyncStep::Done { offset_ns, rtt_ns },
            None => ResyncStep::Idle, // unreachable: ROUNDS > 0 samples just pushed
        }
    }
}

impl Default for ClockResync {
    fn default() -> Self {
        Self::new()
    }
}

/// Accept a batch iff min RTT `≤ max(2 ms, 1.5 × floor)`. Congestion biases
/// offset by queueing delay. The 2 ms floor keeps a near-zero connect RTT
/// (same-host / LAN) from rejecting every later batch over jitter.
pub fn accept_resync(batch_rtt_ns: u64, floor_rtt_ns: u64) -> bool {
    batch_rtt_ns <= (floor_rtt_ns + floor_rtt_ns / 2).max(2_000_000)
}

/// [`ResyncGuard::admit`] outcome.
#[derive(Debug, PartialEq, Eq)]
pub enum ResyncAdmit {
    /// Within the floor guard band: apply this batch's offset.
    Fresh,
    /// Congested: keep the previous offset. `streak` is consecutive rejections
    /// since the last applied batch.
    Rejected { streak: u32 },
    /// Streak hit [`ResyncGuard::MAX_REJECTED_STREAK`]: apply the streak's
    /// min-RTT batch rather than drift further.
    BestOfStreak { offset_ns: i64, rtt_ns: u64 },
}

/// Mid-stream batch admission.
///
/// Floor is the session min RTT, including rejected batches (their min-RTT
/// round is still path evidence). Connect is idle; comparing loaded batches
/// to it rejects them all. After [`Self::MAX_REJECTED_STREAK`] rejections,
/// apply the streak's min-RTT batch: bounded queueing bias beats unbounded drift.
pub struct ResyncGuard {
    /// Session min RTT, including rejected batches.
    floor_rtt_ns: u64,
    rejected_streak: u32,
    /// Min-RTT estimate in the current rejection streak.
    best_pending: Option<(i64, u64)>,
}

impl ResyncGuard {
    /// Rejections tolerated before the streak's best batch is applied anyway.
    pub const MAX_REJECTED_STREAK: u32 = 3;

    pub fn new(connect_rtt_ns: u64) -> ResyncGuard {
        ResyncGuard {
            floor_rtt_ns: connect_rtt_ns,
            rejected_streak: 0,
            best_pending: None,
        }
    }

    pub fn floor_rtt_ns(&self) -> u64 {
        self.floor_rtt_ns
    }

    /// Judge a completed batch. Caller applies the offset on `Fresh` / `BestOfStreak`
    /// and keeps the old one on `Rejected`.
    pub fn admit(&mut self, offset_ns: i64, rtt_ns: u64) -> ResyncAdmit {
        // Compare to the pre-batch floor, then fold this RTT in. Comparing
        // against a floor that already includes the batch would accept everything.
        let fresh = accept_resync(rtt_ns, self.floor_rtt_ns);
        self.floor_rtt_ns = self.floor_rtt_ns.min(rtt_ns);
        if fresh {
            self.rejected_streak = 0;
            self.best_pending = None;
            return ResyncAdmit::Fresh;
        }
        let best = match self.best_pending {
            Some((o, r)) if r <= rtt_ns => (o, r),
            _ => (offset_ns, rtt_ns),
        };
        self.best_pending = Some(best);
        self.rejected_streak += 1;
        if self.rejected_streak >= Self::MAX_REJECTED_STREAK {
            self.rejected_streak = 0;
            self.best_pending = None;
            return ResyncAdmit::BestOfStreak {
                offset_ns: best.0,
                rtt_ns: best.1,
            };
        }
        ResyncAdmit::Rejected {
            streak: self.rejected_streak,
        }
    }
}

/// Applied batches in the skew fit: minutes of history average out batch noise.
const SKEW_POINTS: usize = 5;
/// Skew clamp, offset ns per elapsed ns. 500 ppm is NTP's own slew limit, well
/// past what two free-running crystals disagree by.
const MAX_SKEW: f64 = 500e-6;
/// Error one admitted batch may carry beyond the clamp before it reads as a step.
const STEP_SLACK_NS: f64 = 2_000_000.0;

/// Host-minus-client offset between applied re-syncs. The newest applied batch
/// anchors it; until the next one it moves at the least-squares slope of the
/// last [`SKEW_POINTS`] applied batches, clamped to ±[`MAX_SKEW`]. A batch
/// further from the prediction than the clamp allows over the gap (plus
/// [`STEP_SLACK_NS`]) is a wall-clock step on either end: the fit restarts there.
pub struct SkewModel {
    /// Applied batches as (local monotonic instant, offset ns), oldest first. Never empty.
    points: VecDeque<(Instant, i64)>,
    /// Offset change per elapsed ns.
    skew: f64,
}

impl SkewModel {
    /// Seeded with the connect-time offset, measured at `at`.
    pub fn new(offset_ns: i64, at: Instant) -> SkewModel {
        SkewModel {
            points: VecDeque::from([(at, offset_ns)]),
            skew: 0.0,
        }
    }

    /// The offset at `now`: the newest batch carried at the fitted skew.
    pub fn offset_at(&self, now: Instant) -> i64 {
        let &(at, offset) = self.points.back().expect("seeded non-empty");
        let elapsed = now.saturating_duration_since(at).as_nanos() as f64;
        offset.saturating_add((self.skew * elapsed) as i64)
    }

    /// An applied batch: the new anchor, and one more point for the fit.
    pub fn apply(&mut self, offset_ns: i64, at: Instant) {
        let &(last, _) = self.points.back().expect("seeded non-empty");
        let gap = at.saturating_duration_since(last).as_nanos() as f64;
        let miss = (offset_ns as f64 - self.offset_at(at) as f64).abs();
        if miss > STEP_SLACK_NS + MAX_SKEW * gap {
            self.points.clear();
        }
        if self.points.len() == SKEW_POINTS {
            self.points.pop_front();
        }
        self.points.push_back((at, offset_ns));
        self.skew = self.fit().clamp(-MAX_SKEW, MAX_SKEW);
    }

    /// The fitted skew in ppm, for logs.
    pub fn skew_ppm(&self) -> f64 {
        self.skew * 1e6
    }

    /// Least-squares slope of offset over time; 0 with fewer than two instants.
    fn fit(&self) -> f64 {
        let (t0, o0) = self.points[0];
        let xy = || {
            self.points.iter().map(move |&(t, o)| {
                let x = t.saturating_duration_since(t0).as_nanos() as f64;
                (x, o.saturating_sub(o0) as f64)
            })
        };
        let n = self.points.len() as f64;
        let mx = xy().map(|(x, _)| x).sum::<f64>() / n;
        let my = xy().map(|(_, y)| y).sum::<f64>() / n;
        let sxy: f64 = xy().map(|(x, y)| (x - mx) * (y - my)).sum();
        let sxx: f64 = xy().map(|(x, _)| (x - mx) * (x - mx)).sum();
        if sxx > 0.0 {
            sxy / sxx
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "quic")]
    use crate::quic::v2::{io as v2io, io::FrameReader, msg::decode};
    use crate::quic::*;

    #[test]
    fn clock_offset_picks_min_rtt_and_recovers_offset() {
        // Host +1 ms. Symmetric 200 µs each way recovers OFF; a fat return must lose.
        const OFF: i64 = 1_000_000;
        // t2 = t1 + 200 µs + OFF; t3 = t2 + 50 µs processing; t4 = t3 − OFF + 200 µs.
        let t1 = 0u64;
        let t2 = (t1 as i64 + 200_000 + OFF) as u64;
        let t3 = t2 + 50_000;
        let t4 = (t3 as i64 - OFF + 200_000) as u64;
        let n1 = 1_000_000u64;
        let n2 = (n1 as i64 + 200_000 + OFF) as u64;
        let n3 = n2 + 50_000;
        let n4 = (n3 as i64 - OFF + 5_000_000) as u64; // 5 ms return → big RTT
        let (offset, rtt) =
            clock_offset_ns(&[(n1, n2, n3, n4), (t1, t2, t3, t4)]).expect("non-empty");
        assert_eq!(offset, OFF);
        assert_eq!(rtt, 400_000);
        assert!(clock_offset_ns(&[]).is_none());
    }

    #[test]
    fn clock_resync_collects_rounds_and_ignores_stale_echoes() {
        // Host +1 ms; 100 µs one-way except one congested round.
        const OFF: i64 = 1_000_000;
        let echo_for = |t1: u64, one_way: u64| ClockEcho {
            t1_ns: t1,
            t2_ns: (t1 as i64 + one_way as i64 + OFF) as u64,
            t3_ns: (t1 as i64 + one_way as i64 + OFF) as u64 + 10_000,
        };
        let t4_for = |e: &ClockEcho, one_way: u64| (e.t3_ns as i64 - OFF + one_way as i64) as u64;

        let mut rs = ClockResync::new();
        assert_eq!(
            rs.on_echo(&echo_for(42, 100_000), 500_000),
            ResyncStep::Idle
        );

        let mut probe = rs.begin(1_000_000);
        // t1=42 is the abandoned pre-begin probe.
        assert_eq!(
            rs.on_echo(&echo_for(42, 100_000), 500_000),
            ResyncStep::Idle
        );
        for round in 0..ClockResync::ROUNDS {
            // Round 3: 5 ms one-way, must lose min-RTT.
            let one_way = if round == 3 { 5_000_000 } else { 100_000 };
            let echo = echo_for(probe.t1_ns, one_way);
            let t4 = t4_for(&echo, one_way);
            match rs.on_echo(&echo, t4) {
                ResyncStep::MoreRounds => {
                    assert!(round < ClockResync::ROUNDS - 1, "batch overran its rounds");
                    // No probe in flight until next_probe: a duplicate must Idle.
                    assert_eq!(rs.on_echo(&echo, t4), ResyncStep::Idle);
                    // Stamp at send time so the 7 ms gap is not in the measured RTT.
                    probe = rs.next_probe(t4 + 7_000_000);
                }
                ResyncStep::Done { offset_ns, rtt_ns } => {
                    assert_eq!(round, ClockResync::ROUNDS - 1, "batch ended early");
                    assert_eq!(offset_ns, OFF, "min-RTT round recovers the offset exactly");
                    assert_eq!(rtt_ns, 200_000); // 2×100 µs; host processing (t3−t2) excluded
                }
                ResyncStep::Idle => panic!("matched echo must advance the batch"),
            }
        }
        // Matching-t1 replay after Done must not advance.
        assert_eq!(
            rs.on_echo(&echo_for(probe.t1_ns, 100_000), probe.t1_ns + 300_000),
            ResyncStep::Idle
        );

        // begin() mid-batch: the old probe's echo is stale.
        let old = rs.begin(2_000_000);
        let fresh = rs.begin(3_000_000);
        assert_eq!(
            rs.on_echo(&echo_for(old.t1_ns, 100_000), 2_300_000),
            ResyncStep::Idle
        );
        assert_eq!(
            rs.on_echo(&echo_for(fresh.t1_ns, 100_000), 3_300_000),
            ResyncStep::MoreRounds
        );
    }

    #[test]
    fn resync_guard_floor_tracking_and_bounded_streak() {
        // Connect 400 µs idle; the 2 ms accept_resync floor governs.
        let mut g = ResyncGuard::new(400_000);
        assert_eq!(g.admit(10, 1_500_000), ResyncAdmit::Fresh);
        assert_eq!(g.admit(11, 300_000), ResyncAdmit::Fresh);
        assert_eq!(g.floor_rtt_ns(), 300_000);

        // 4–6 ms all exceed max(2 ms, 1.5 × 300 µs).
        assert_eq!(g.admit(100, 6_000_000), ResyncAdmit::Rejected { streak: 1 });
        assert_eq!(g.admit(200, 4_000_000), ResyncAdmit::Rejected { streak: 2 });
        // Cap applies the streak min-RTT (4 ms / offset 200), not the last batch.
        assert_eq!(
            g.admit(300, 5_000_000),
            ResyncAdmit::BestOfStreak {
                offset_ns: 200,
                rtt_ns: 4_000_000
            }
        );
        assert_eq!(g.admit(400, 5_000_000), ResyncAdmit::Rejected { streak: 1 });
        assert_eq!(g.admit(500, 350_000), ResyncAdmit::Fresh);

        // A batch that *is* the new floor is still Fresh (compared to the pre-batch floor).
        let mut g2 = ResyncGuard::new(10_000_000);
        assert_eq!(g2.admit(1, 8_000_000), ResyncAdmit::Fresh);
        assert_eq!(g2.floor_rtt_ns(), 8_000_000);
    }

    #[test]
    fn skew_model_carries_drift_between_batches_and_restarts_on_a_step() {
        use std::time::{Duration, Instant};
        // 68 ppm: 4.1 ms a minute. Batches land 60/120/180 s apart (rejections
        // between) with ±300 µs of batch error.
        const PPM: f64 = 68e-6;
        let t0 = Instant::now();
        let truth = |s: u64, base: i64| base + (PPM * s as f64 * 1e9) as i64;
        let mut m = SkewModel::new(truth(0, 0), t0);
        let mut at = 0u64;
        for (i, gap) in [60u64, 120, 180, 60, 180, 120, 60, 180]
            .into_iter()
            .enumerate()
        {
            for s in (at..at + gap).step_by(5) {
                let err = m.offset_at(t0 + Duration::from_secs(s)) - truth(s, 0);
                // The first gap has no skew yet; uncorrected, 180 s is 12 ms.
                if i > 0 {
                    assert!(err.abs() < 1_200_000, "{err} ns off at {s} s");
                }
            }
            at += gap;
            let noise = [300_000, -300_000, 150_000, -150_000][i % 4];
            m.apply(truth(at, 0) + noise, t0 + Duration::from_secs(at));
        }

        // The client's clock steps 250 ms: the fit restarts from that batch alone.
        at += 60;
        let stepped = truth(at, -250_000_000);
        m.apply(stepped, t0 + Duration::from_secs(at));
        assert_eq!(m.offset_at(t0 + Duration::from_secs(at + 60)), stepped);
        at += 60;
        m.apply(truth(at, -250_000_000), t0 + Duration::from_secs(at));
        let err = m.offset_at(t0 + Duration::from_secs(at + 120)) - truth(at + 120, -250_000_000);
        assert!(err.abs() < 100_000, "{err} ns off after re-learning");

        // 1.5 ms in 1 s is 1500 ppm; the fit carries 500 at most.
        let mut c = SkewModel::new(0, t0);
        c.apply(1_500_000, t0 + Duration::from_secs(1));
        let carried = c.offset_at(t0 + Duration::from_secs(11)) - 1_500_000;
        assert!(
            (carried - 5_000_000).abs() <= 1,
            "{carried} ns carried in 10 s"
        );
    }

    #[test]
    fn clock_resync_acceptance_guard() {
        // 10 ms connect: accept up to 1.5×.
        assert!(accept_resync(14_000_000, 10_000_000));
        assert!(!accept_resync(16_000_000, 10_000_000));
        // 200 µs connect: the 2 ms floor governs.
        assert!(accept_resync(1_900_000, 200_000));
        assert!(!accept_resync(2_100_000, 200_000));
        // Inclusive bound.
        assert!(accept_resync(2_000_000, 0));
        assert!(accept_resync(15_000_000, 10_000_000));
    }

    /// A message the host sends during the rounds neither ends them nor is lost: the
    /// control task reads it next.
    #[cfg(feature = "quic")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clock_sync_keeps_a_message_that_arrives_mid_rounds() {
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let host = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (mut send, recv) = conn.accept_bi().await.unwrap();
            let mut recv = FrameReader::new(recv);
            let early = AudioState { muted: true };
            for round in 0..8 {
                let (ty, body) = recv.read_frame().await.unwrap();
                let probe = decode::<ClockProbe>(ty, &body).unwrap();
                if round == 2 {
                    v2io::send(&mut send, &early).await.unwrap();
                }
                let t = wall_clock_ns();
                let echo = ClockEcho {
                    t1_ns: probe.t1_ns,
                    t2_ns: t,
                    t3_ns: t,
                };
                v2io::send(&mut send, &echo).await.unwrap();
            }
            (server, conn, send)
        });
        let client = endpoint::client_insecure().unwrap();
        let conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let mut recv = FrameReader::new(recv);
        let skew = clock_sync(&mut send, &mut recv)
            .await
            .expect("host answered");
        assert_eq!(skew.rounds, 8);
        let _host = host.await.unwrap();
        let (ty, body) = recv.read_frame().await.unwrap();
        assert_eq!(
            decode::<AudioState>(ty, &body).unwrap(),
            AudioState { muted: true }
        );
    }

    /// A host that answers a probe with a flood ends the rounds: the sync holds a bounded
    /// number of frames, and every frame still reaches the next reader in order.
    #[cfg(feature = "quic")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clock_sync_ends_when_a_host_floods_the_rounds() {
        const FLOOD: usize = 200;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let host = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (mut send, recv) = conn.accept_bi().await.unwrap();
            let mut recv = FrameReader::new(recv);
            let (ty, body) = recv.read_frame().await.unwrap();
            let probe = decode::<ClockProbe>(ty, &body).unwrap();
            for i in 0..FLOOD {
                v2io::send(&mut send, &AudioState { muted: i % 2 == 0 })
                    .await
                    .unwrap();
            }
            let t = wall_clock_ns();
            let echo = ClockEcho {
                t1_ns: probe.t1_ns,
                t2_ns: t,
                t3_ns: t,
            };
            v2io::send(&mut send, &echo).await.unwrap();
            (server, conn, send)
        });
        let client = endpoint::client_insecure().unwrap();
        let conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let mut recv = FrameReader::new(recv);
        assert!(
            clock_sync(&mut send, &mut recv).await.is_none(),
            "the rounds read past the flood"
        );
        let _host = host.await.unwrap();
        for i in 0..FLOOD {
            let (ty, body) = recv.read_frame().await.unwrap();
            assert_eq!(
                decode::<AudioState>(ty, &body).unwrap(),
                AudioState { muted: i % 2 == 0 },
                "frame {i}"
            );
        }
        let (ty, body) = recv.read_frame().await.unwrap();
        assert!(decode::<ClockEcho>(ty, &body).is_ok());
    }
}
