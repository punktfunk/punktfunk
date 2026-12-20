//! The scenario table, and the field calibration that accepts the simulator.
//!
//! C1–C7 replay the conditions of the 09-16/17 traces and Klos54's 70
//! sessions; the other rows are modelled cases, some sized from a field
//! reading. Every tuned number carries the reading it came from.

use super::client::{ClientCfg, DecodeCfg, Repair};
use super::host::{ContentPhase, HostCfg};
use super::link::LinkCfg;
use super::{run, Scenario, SessionCfg};
use crate::abr::probe::wall_ceiling_kbps;
use crate::abr::stream_ceiling_kbps;
use crate::quic::Codec;

/// `PUNKTFUNK_ABR_PROBE_KBPS` on the webOS client: the burst target it pins
/// so a 2 Gbps default does not take the picture with it.
const WEBOS_PROBE_KBPS: u32 = 320_000;

/// Display, capture and encoder bring-up. Windows measured
/// `plane_bound+1848 … first_packet+4815`; the ramp lives in that gap.
const BRINGUP_MS: u64 = 2_500;

/// The same scenario against a host that serves the bring-up ramp: video
/// waits for the pipeline, and the client measures the link in that gap.
fn with_ramp(mut sc: Scenario) -> Scenario {
    for s in &mut sc.sessions {
        if s.host.ramp {
            continue; // already a ramp scenario, with a bring-up of its own
        }
        s.host.ramp = true;
        s.host.bringup_ms = s.join_ms + BRINGUP_MS;
        s.client.ramp = true;
        // An injected ceiling replays a host that paused video for its
        // burst. The ramp is that measurement, so it runs instead.
        if s.client.ceiling_at.take().is_some() {
            s.client.probe = true;
        }
    }
    sc
}

/// A calibration kept as it was recorded: an old host, no ramp, video from
/// the first millisecond.
fn legacy(mut sc: Scenario, name: &'static str) -> Scenario {
    sc.name = name;
    for s in &mut sc.sessions {
        s.host.headroom = false;
    }
    sc
}

/// What a session that respects a measured wall holds here: the ceiling the
/// ramp leaves under `measured_kbps`, split between the sessions sharing the
/// path and bounded by the stream's own shape.
///
/// `to90_s` is read against this. The link's nominal capacity is the wrong
/// yardstick — a session parked under its wall by design would read as one
/// that never arrived, which is the program's best rows reporting as its
/// worst. Derived from the ceiling rule, so both move together.
///
/// `measured_kbps` is what the ramp reads on this link, which is the capacity
/// unless a deep queue stretches the step that trips the wall.
fn wall_respecting_kbps(measured_kbps: u32, sessions: u32, stream_cap_kbps: u32) -> u32 {
    wall_ceiling_kbps(measured_kbps / sessions.max(1)).min(stream_cap_kbps)
}

/// 4K165 HEVC 8-bit — the G5 sessions' mode.
fn cap_4k165() -> u32 {
    stream_ceiling_kbps(3840, 2160, 165, Codec::H265, 8, 0)
}

/// 1080p30 HEVC — Klos54's mode.
fn cap_1080p30() -> u32 {
    stream_ceiling_kbps(1920, 1080, 30, Codec::H265, 8, 0)
}

/// Content that fills its target and produces every frame.
fn full() -> Vec<ContentPhase> {
    vec![ContentPhase::default()]
}

/// The G5's own decode readings: 110–240 µs against a 6 060 µs budget.
fn g5_decode() -> DecodeCfg {
    DecodeCfg {
        base_us: 130,
        jitter_us: 110,
        knee_kbps: u32::MAX,
        us_per_mbps: 0,
    }
}

/// One Automatic session at 4K165 over the G5's Wi-Fi.
fn tv_session(
    start_kbps: u32,
    ceiling_at: Option<(u64, u32)>,
    content: Vec<ContentPhase>,
) -> SessionCfg {
    SessionCfg {
        join_ms: 0,
        leave_ms: u64::MAX,
        host: HostCfg {
            fps: 165,
            audio_kbps: 512,
            encode_us: 3_550,
            encode_jitter_us: 300,
            content,
            ..HostCfg::default()
        },
        client: ClientCfg {
            start_kbps,
            refresh_hz: 165,
            stream_cap_kbps: cap_4k165(),
            audio_kbps: 512,
            decode: g5_decode(),
            // A scenario that injects the ceiling is replaying a host that
            // paused video for the burst; it runs no probe of its own, and
            // must hand the measurement over before the first window closes
            // — an unmeasured session climbs toward its stream shape.
            probe: ceiling_at.is_none(),
            ceiling_at,
            ..ClientCfg::default()
        },
    }
}

/// C1 — the G5's clean start, 19:55:46–19:56:08 on 09-16.
///
/// The content numbers come out of the trace. `active_pct` is
/// `123 × actual × 1.5 ÷ next` over its twelve decisions: 106–112 new-content
/// frames a window, so the source ran at ~145 of the session's 165 fps.
/// `fill_pct` is what each frame then spent of its allowance — 0.67 over the
/// first seconds and 0.84 by the top, so two motion phases.
pub(super) fn wifi_tv() -> Scenario {
    Scenario {
        name: "wifi_tv",
        seed: 0x7A_5100,
        duration_ms: 40_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            stall_every_ms: 0,
            ..LinkCfg::default()
        },
        sessions: vec![tv_session(
            20_000,
            Some((0, 171_294)),
            vec![
                ContentPhase {
                    until_ms: 10_000,
                    fill_pct: 68,
                    active_pct: 88,
                    ..ContentPhase::default()
                },
                ContentPhase {
                    fill_pct: 78,
                    active_pct: 88,
                    ..ContentPhase::default()
                },
            ],
        )],
        achievable_kbps: 171_294,
        blip_at_ms: None,
    }
}

/// C2 — the sawtooth: at the ceiling, one unrecoverable frame.
pub(super) fn wifi_good() -> Scenario {
    Scenario {
        name: "wifi_good",
        seed: 0x7A_5200,
        duration_ms: 70_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            stall_every_ms: 25_000,
            stall_ms: 100,
            ..LinkCfg::default()
        },
        sessions: vec![tv_session(
            171_294,
            Some((0, 171_294)),
            vec![ContentPhase {
                fill_pct: 80,
                active_pct: 88,
                ..ContentPhase::default()
            }],
        )],
        achievable_kbps: 171_294,
        blip_at_ms: Some(30_000),
    }
}

/// C6 — the burst takes the picture with it.
///
/// The burst runs beside live video (#1146), so on a link it overdrives the
/// video frames beside it die. The client freezes and asks for a keyframe
/// every 100 ms until one lands; the host answers most asks with an
/// intra-refresh wave (`host173` 09-17 09:53–09:54: `keyframe_req=9 idr=2
/// rfi=8`), which does not unfreeze a client that lost its reference. The
/// asks that outlive the discarded tail window land in the first judged
/// window, and four of them reach `RECOVERY_KF_SEVERE`.
pub(super) fn wifi_tv_probe_damage() -> Scenario {
    let mut s = tv_session(
        20_000,
        None,
        vec![
            ContentPhase {
                until_ms: 10_000,
                fill_pct: 68,
                active_pct: 88,
                ..ContentPhase::default()
            },
            ContentPhase {
                fill_pct: 78,
                active_pct: 88,
                ..ContentPhase::default()
            },
        ],
    );
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.recovery_ms = 1_200;
    Scenario {
        name: "wifi_tv_probe_damage",
        seed: 0x7A_5E00,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            // A consumer AP's aggregation queue, not the 60 ms a switch
            // holds. Under 180 ms every ask lands in the discarded tail;
            // over 320 ms the queue swallows the whole burst and no frame
            // dies at all.
            buffer_ms: 250,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// C7 — the same burst, quieter: the freeze is short enough that only two or
/// three asks reach a judged window. Two is under the severe bar but at
/// `RECOVERY_KF_BAD`: judged, they would make the window bad and end slow
/// start with no cut for any log to mark, and the session would crawl at +6 %.
///
/// The second field session of 09-17 (`host173` 10:03): probe complete
/// 10:03:20.3, then 25 955 · 27 578 · 29 302 · 31 134, no cut anywhere, and
/// 31 134 held for three and a half minutes.
pub(super) fn wifi_tv_probe_stalled() -> Scenario {
    let mut sc = wifi_tv_probe_damage();
    sc.name = "wifi_tv_probe_stalled";
    sc.seed = 0x7A_6500;
    sc.sessions[0].host.recovery_ms = 1_050;
    sc
}

/// C3 — one lost frame inside the first 10 s, on a link with room.
pub(super) fn slow_start_spent() -> Scenario {
    Scenario {
        name: "slow_start_spent",
        seed: 0x7A_5300,
        duration_ms: 230_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![tv_session(
            20_000,
            None,
            vec![
                // Nine seconds of content that does not fill three quarters
                // of the target authorises no climb — the session was still
                // at 20 000 when the host log's severe window landed. 40 %
                // of the allowance, not 75: the 2-shard parity floor pads a
                // 4K165 frame at 20 Mbps by half again.
                ContentPhase {
                    until_ms: 9_000,
                    fill_pct: 40,
                    ..ContentPhase::default()
                },
                ContentPhase::default(),
            ],
        )],
        achievable_kbps: 171_294,
        blip_at_ms: Some(6_000),
    }
}

/// A host that refuses climbs for ten seconds mid-session, naming its encode
/// cadence. The link is fine and the encoder holds every rate it is at, so
/// nothing but the refusal stops the climb.
///
/// The refusal is the same short ack an encoder ceiling sends. Read as a
/// ceiling it costs a learned cap and a 12 s re-probe ladder on a limit that
/// clears on its own; read as cadence it costs the climbs inside the window
/// and one clean run.
pub(super) fn host_cadence_refusal() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.cadence_refusal_ms = (8_000, 18_000);
    Scenario {
        name: "host_cadence_refusal",
        seed: 0x7A_7200,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// C4 — .21's saturated GPU: encode 16.5–21 ms against a 6 060 µs budget.
///
/// Contention swings over seconds, so the window means swing with it — that
/// swing, not the level, is what a rolling minimum reads as a rise once our
/// own cut has cleared the healthy baseline.
pub(super) fn gpu_saturated() -> Scenario {
    let mut s = tv_session(40_000, None, full());
    s.host.encode_us = 3_550;
    s.host.encode_jitter_us = 300;
    s.host.loaded_encode_us = 16_500;
    s.host.loaded_from_ms = 12_000;
    s.host.encode_swing_us = 4_500;
    s.host.encode_swing_ms = 1_500;
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    Scenario {
        name: "gpu_saturated",
        seed: 0x7A_5400,
        duration_ms: 110_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// An encoder whose time really is a function of the rate: past 40 Mbps
/// every extra megabit costs 200 µs against a 6 060 µs budget.
///
/// The notch is answered here, so it is kept and the next rise takes another:
/// the session must walk down to where the encoder keeps up instead of
/// standing the driver down.
pub(super) fn encoder_weak() -> Scenario {
    let mut s = tv_session(40_000, None, full());
    // A host that leaves the rate to the client: this row is the client's encode driver
    // alone. The `encode_` rows are the host holding the rate itself.
    s.host.headroom = false;
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.encode_knee_kbps = 40_000;
    s.host.encode_us_per_mbps = 200;
    Scenario {
        name: "encoder_weak",
        seed: 0x7A_7100,
        duration_ms: 110_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// Frames from half to a little over their allowance, four in five of it on average: a
/// window the client reads as used, of which about half the frames are full.
fn mixed() -> Vec<ContentPhase> {
    vec![ContentPhase {
        fill_pct: 80,
        size_jitter_pct: 40,
        ..ContentPhase::default()
    }]
}

/// A measured encoder with a knee: 3440×1440 at 175 Hz, HEVC 10-bit 4:4:4. A frame
/// takes 4.25–4.5 ms of the 5.71 ms interval up to 250 Mbit/s of frame size, then 2.6 µs
/// for every Mbit/s past it.
fn knee_175() -> HostCfg {
    HostCfg {
        fps: 175,
        audio_kbps: 512,
        encode_us: 4_250,
        encode_jitter_us: 250,
        size_knee_kbps: 250_000,
        size_ns_per_mbps: 2_600,
        content: mixed(),
        ..HostCfg::default()
    }
}

/// One Automatic session over 2.5 GbE whose host encoder is the limit, never the link.
/// `achievable_kbps` is what that encoder holds inside its interval, or `0` for all the
/// stream takes.
fn encode_bound(name: &'static str, seed: u64, host: HostCfg, achievable_kbps: u32) -> Scenario {
    let hz = host.fps;
    let cap = stream_ceiling_kbps(3440, 1440, hz, Codec::H265, 10, crate::quic::CHROMA_IDC_444);
    Scenario {
        name,
        seed,
        duration_ms: 120_000,
        link: LinkCfg {
            capacity: vec![(0, 2_350_000)],
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![SessionCfg {
            join_ms: 0,
            leave_ms: u64::MAX,
            host,
            client: ClientCfg {
                start_kbps: 20_000,
                refresh_hz: hz,
                stream_cap_kbps: cap,
                audio_kbps: 512,
                ..ClientCfg::default()
            },
        }],
        achievable_kbps: if achievable_kbps == 0 {
            cap
        } else {
            achievable_kbps
        },
        blip_at_ms: None,
    }
}

/// The field encoder on content that uses its rate: the climb has to stop where full
/// frames still fit the interval, with no frame late.
pub(super) fn encode_knee_175() -> Scenario {
    encode_bound("encode_knee_175", 0x7A_9000, knee_175(), 600_000)
}

/// A knee fifteen times as steep at 120 Hz: 6 ms of the 8.33 ms interval, then 40 µs for
/// every Mbit/s of frame size past 60 Mbit/s. One climb of half again is past the interval.
pub(super) fn encode_steep_knee() -> Scenario {
    let host = HostCfg {
        fps: 120,
        encode_us: 6_000,
        encode_jitter_us: 200,
        size_knee_kbps: 60_000,
        size_ns_per_mbps: 40_000,
        ..knee_175()
    };
    encode_bound("encode_steep_knee", 0x7A_9100, host, 110_000)
}

/// The GPU gets busy 40 s in and every frame takes 1.6 ms longer, past the interval at
/// any rate. The rate is not the lever: a step down buys nothing and goes back.
pub(super) fn encode_gpu_load_flat() -> Scenario {
    let host = HostCfg {
        size_ns_per_mbps: 0,
        loaded_encode_us: 5_850,
        loaded_from_ms: 40_000,
        ..knee_175()
    };
    encode_bound("encode_gpu_load_flat", 0x7A_9200, host, 0)
}

/// The GPU gets busy 40 s in and every frame takes 0.6 ms longer: the rate the encoder
/// held is now past its interval, and a lower one is not. The step down stays.
pub(super) fn encode_gpu_load_rate() -> Scenario {
    let host = HostCfg {
        loaded_encode_us: 4_850,
        loaded_from_ms: 40_000,
        ..knee_175()
    };
    encode_bound("encode_gpu_load_rate", 0x7A_9300, host, 600_000)
}

/// The field encoder on content that fills its frames one second in three. A climb
/// granted on the light seconds would land past the interval in the heavy one.
pub(super) fn encode_bursty() -> Scenario {
    let mut host = knee_175();
    host.content = (0..40u64)
        .flat_map(|i| {
            [
                ContentPhase {
                    until_ms: i * 3_000 + 2_000,
                    fill_pct: 30,
                    ..ContentPhase::default()
                },
                ContentPhase {
                    until_ms: (i + 1) * 3_000,
                    ..ContentPhase::default()
                },
            ]
        })
        .collect();
    encode_bound("encode_bursty", 0x7A_9400, host, 600_000)
}

/// An encoder that needs 5.9 ms of a 5.71 ms interval with nothing to do, at any rate.
/// No rate helps it, so none is taken away and a climb is not refused.
pub(super) fn encode_slow_at_idle() -> Scenario {
    let host = HostCfg {
        encode_us: 5_900,
        encode_jitter_us: 100,
        size_ns_per_mbps: 0,
        ..knee_175()
    };
    encode_bound("encode_slow_at_idle", 0x7A_9500, host, 0)
}

/// One 1080p30 Automatic session over Klos54's WireGuard path.
fn wg_session() -> SessionCfg {
    SessionCfg {
        join_ms: 0,
        leave_ms: u64::MAX,
        host: HostCfg {
            fps: 30,
            audio_kbps: 128,
            encode_us: 6_000,
            encode_jitter_us: 500,
            content: full(),
            ..HostCfg::default()
        },
        client: ClientCfg {
            start_kbps: 20_000,
            refresh_hz: 30,
            stream_cap_kbps: cap_1080p30(),
            audio_kbps: 128,
            decode: DecodeCfg {
                base_us: 4_000,
                jitter_us: 800,
                knee_kbps: u32::MAX,
                us_per_mbps: 0,
            },
            ..ClientCfg::default()
        },
    }
}

/// C5 — the tunnel: 10–18 Mbps behind a bloated queue.
///
/// Buffer, loss, delay and wander period are mid-range of #1131/#1228.
/// Capacity is 12 500 kbps because that is where his wall actually stood on
/// three separate nights (12.58 · 12.49 · 12.00 Mbps); ±30 % over three
/// minutes puts the session between 8.8 and 16.3.
pub(super) fn wan_wg_12(seed: u64, duration_ms: u64) -> Scenario {
    Scenario {
        name: "wan_wg_12",
        seed,
        duration_ms,
        link: LinkCfg {
            capacity: vec![(0, 12_500)],
            wander_pct: 30,
            wander_ms: 180_000,
            buffer_ms: 450,
            base_delay_ms: 10,
            loss_ppm: 7_000,
            ..LinkCfg::default()
        },
        sessions: vec![wg_session()],
        // The ramp reads 10 811 here, not 12 500: the step that trips the
        // wall drains through 450 ms of the queue it is measuring.
        achievable_kbps: wall_respecting_kbps(10_811, 1, cap_1080p30()),
        blip_at_ms: None,
    }
}

/// The rig's tunnel, long enough for the re-probe clock to lift into the wall
/// and for what follows to be read.
///
/// The hazard: a lift over the wall, a queue that fills for the best part of a
/// minute while the delay baseline learns the rise, and then a tail drop.
pub(super) fn wan_lift_overshoot() -> Scenario {
    Scenario {
        name: "wan_lift_overshoot",
        seed: 0x7A_7500,
        duration_ms: 600_000,
        link: LinkCfg {
            capacity: vec![(0, 12_500)],
            // The rig's, to the parameter: 494 packets of queue, 0.7 % loss,
            // and a capacity that wanders ±30 % every three minutes — which
            // is what turns a cap the ladder lifted into an overshoot.
            wander_pct: 30,
            wander_ms: 180_000,
            buffer_ms: 450,
            base_delay_ms: 10,
            loss_ppm: 7_000,
            ..LinkCfg::default()
        },
        sessions: vec![wg_session()],
        // Three quarters of nominal: what a session that respects a link
        // wandering ±30 % can hold.
        achievable_kbps: 9_375,
        blip_at_ms: None,
    }
}

/// A wall with almost no queue behind it: the overshoot the cap ladder's next
/// rung takes shows as lost frames with the delay still flat.
///
/// 100 Mbps and 8 ms of buffer — a policer, or a shaper whose queue holds one
/// 165 Hz frame. The ramp measures the wall, the cap parks under it, and each
/// re-probe rung lifts 12.5 % until one lands over, where the link answers by
/// dropping frame tails instead of queueing them. No loss process and no
/// wander: the only damage here is the session's own overshoot.
pub(super) fn wan_shallow_wall() -> Scenario {
    Scenario {
        name: "wan_shallow_wall",
        seed: 0x7A_7700,
        duration_ms: 600_000,
        link: LinkCfg {
            capacity: vec![(0, 100_000)],
            buffer_ms: 8,
            base_delay_ms: 10,
            ..LinkCfg::default()
        },
        sessions: vec![tv_session(20_000, None, full())],
        achievable_kbps: wall_respecting_kbps(100_000, 1, cap_4k165()),
        blip_at_ms: None,
    }
}

/// The rig's tunnel, losing one frame to a burst longer than a frame's parity.
///
/// The window it is for carries nothing else: the delay sits on its 10 ms
/// floor and the wire carries 100–105 % of the target. The Gilbert-Elliott
/// run is sized to the 14–17 frames per ten minutes the rig loses on this
/// path — one frame every 40 s or so, rarely two together. Static capacity,
/// so the only other event is the cap ladder asking the wall again.
pub(super) fn wan_lone_loss() -> Scenario {
    let mut s = wg_session();
    // A wave answers the keyframe ask: the refresh is paid for out of the
    // same budget, so one ask costs the wire nothing and the picture comes
    // back on the next frame.
    s.host.idr_pct = 100;
    s.host.recovery_ms = 0;
    Scenario {
        name: "wan_lone_loss",
        seed: 0x7A_7800,
        duration_ms: 600_000,
        link: LinkCfg {
            capacity: vec![(0, 12_500)],
            buffer_ms: 450,
            base_delay_ms: 10,
            loss_ppm: 7_000,
            burst_in_ppm: 800,
            burst_out_ppm: 990_000,
            burst_shards: 8,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 9_375,
        blip_at_ms: None,
    }
}

/// A path again, its client repairing short frames another way: NACK first, or
/// references only to acknowledged frames. Served by the ramp, as the row it
/// copies is in the table.
fn repairing(mut sc: Scenario, name: &'static str, repair: Repair) -> Scenario {
    sc.name = name;
    for s in &mut sc.sessions {
        s.client.repair = repair;
    }
    with_ramp(sc)
}

/// The rig's Wi-Fi profile: a static 245 Mbps link, and a source that
/// fills 78 % of whatever allowance it is given.
///
/// A clean window therefore delivers 78 % of the rate — the content is the
/// limiter, not the link — and one airtime stall is enough to make the delay
/// read badly for a window.
pub(super) fn wifi_content_bound() -> Scenario {
    let s = tv_session(
        20_000,
        None,
        vec![ContentPhase {
            fill_pct: 78,
            ..ContentPhase::default()
        }],
    );
    Scenario {
        name: "wifi_content_bound",
        seed: 0x7A_7600,
        duration_ms: 180_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 250,
            base_delay_ms: 3,
            // Two 300 ms scheduling stalls, 1.5 s apart, and no loss — after
            // `lc-wifi-1`'s delay steps at 101.9 s and 102.7 s.
            hiccups: vec![(120_000, 300), (121_500, 300)],
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A client whose path holds every step's tail back a fixed 10 ms: Feros's
/// Steam Deck on 5 GHz (10-26) read 30–35 ms of arrivals against 25 ms steps
/// at every rate from 5 to 640 Mbps, with every packet in, and ten network
/// checks read 10–656 Mbps. A queue stretches by the rate; this does not.
pub(super) fn wifi_tail_hold() -> Scenario {
    let mut sc = wifi_good();
    sc.name = "wifi_tail_hold";
    sc.sessions[0].client.probe_hold_ms = 10;
    sc
}

/// Klos54's tunnel as the rig measured it: 12.05 Mbps behind a queue deep
/// enough that the ramp's deciding step drains through it and reads ~17 %
/// low.
///
/// The reading is the thing under test, so the yardstick here is the link
/// rather than what the ramp licensed: a session that treats the reading as
/// a ceiling never reaches it, and one that treats it as a cap to be re-asked
/// does, without buying the rate with frames.
pub(super) fn wan_ramp_reads_low() -> Scenario {
    Scenario {
        name: "wan_ramp_reads_low",
        seed: 0x7A_7400,
        duration_ms: 600_000,
        link: LinkCfg {
            capacity: vec![(0, 12_050)],
            buffer_ms: 900,
            base_delay_ms: 10,
            loss_ppm: 7_000,
            ..LinkCfg::default()
        },
        sessions: vec![wg_session()],
        // What the link carries, not what one step of a ramp saw of it.
        achievable_kbps: 10_845,
        blip_at_ms: None,
    }
}

/// A tunnel that browns out for ten seconds after a clean run, then comes
/// back — the case a delivered-rate cut has to leave alone once it lands.
///
/// The clean run is what makes it: the rolling delay minimum still remembers
/// the uncongested floor, so the queue the overshoot built reads as a rise for
/// as long as it takes to empty. Every one of those windows would otherwise
/// be a second verdict on a rate that is already under the wall.
pub(super) fn wan_brownout() -> Scenario {
    Scenario {
        name: "wan_brownout",
        seed: 0x7A_6E00,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 20_000), (30_000, 9_000), (60_000, 20_000)],
            buffer_ms: 2_000,
            base_delay_ms: 30,
            ..LinkCfg::default()
        },
        sessions: vec![wg_session()],
        achievable_kbps: wall_respecting_kbps(20_000, 1, cap_1080p30()),
        blip_at_ms: None,
    }
}

/// A wired session: the link is never the limit.
fn lan(name: &'static str, capacity_kbps: u32, refresh_hz: u32) -> Scenario {
    let cap = stream_ceiling_kbps(3840, 2160, refresh_hz, Codec::H265, 8, 0);
    Scenario {
        name,
        seed: 0x7A_5600,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, capacity_kbps)],
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![SessionCfg {
            join_ms: 0,
            leave_ms: u64::MAX,
            host: HostCfg {
                fps: refresh_hz,
                audio_kbps: 512,
                content: full(),
                ..HostCfg::default()
            },
            client: ClientCfg {
                start_kbps: 20_000,
                refresh_hz,
                stream_cap_kbps: cap,
                audio_kbps: 512,
                ..ClientCfg::default()
            },
        }],
        achievable_kbps: wall_respecting_kbps(capacity_kbps, 1, cap),
        blip_at_ms: Some(30_000),
    }
}

pub(super) fn lan_10g() -> Scenario {
    lan("lan_10g", 10_000_000, 120)
}

pub(super) fn lan_1g() -> Scenario {
    lan("lan_1g", 1_000_000, 120)
}

/// 1 GbE to a receiver that loses the first three packets of every fiftieth frame: an
/// adapter waking from its power state. Nothing on the path is full.
pub(super) fn lan_head_loss() -> Scenario {
    let mut s = lan("lan_head_loss", 1_000_000, 120);
    s.link.head_every = 50;
    s.link.head_shards = 3;
    s.blip_at_ms = None;
    s
}

/// 1 GbE through a queue that drops the last two packets of every frame: parity, so every
/// frame still decodes while the link says it is full.
pub(super) fn lan_tail_parity_loss() -> Scenario {
    let mut s = lan("lan_tail_parity_loss", 1_000_000, 120);
    s.link.tail_shards = 2;
    s.blip_at_ms = None;
    s
}

/// 1 GbE that loses one whole frame every two seconds and nothing else: no queue, no
/// tail, flat delay. Each is the recovery plane's to answer, not the rate's.
pub(super) fn lan_lone_dead_frame() -> Scenario {
    let mut s = lan("lan_lone_dead_frame", 1_000_000, 120);
    s.sessions[0].client.dead_every_ms = 2_000;
    s.blip_at_ms = Some(2_000);
    s
}

/// 1 GbE at both ports under a 1080p60 stream: the ramp stops at what the stream needs,
/// and the ports say the link is 1 Gbit/s before and after it.
pub(super) fn lan_1g_two_ports() -> Scenario {
    let mut s = lan("lan_1g_two_ports", 1_000_000, 60);
    let cap = stream_ceiling_kbps(1920, 1080, 60, Codec::H265, 8, 0);
    let c = &mut s.sessions[0].client;
    c.stream_cap_kbps = cap;
    c.ports = Some((1_000, 1_000));
    s.achievable_kbps = wall_respecting_kbps(1_000_000, 1, cap);
    s
}

/// A cell that moves between 2 and 50 Mbps with handover stalls.
pub(super) fn lte_variable() -> Scenario {
    let mut s = wg_session();
    s.client.start_kbps = 20_000;
    Scenario {
        name: "lte_variable",
        seed: 0x7A_5700,
        duration_ms: 180_000,
        link: LinkCfg {
            capacity: vec![
                (0, 30_000),
                (40_000, 8_000),
                (75_000, 50_000),
                (110_000, 2_500),
                (140_000, 18_000),
            ],
            wander_pct: 20,
            wander_ms: 20_000,
            buffer_ms: 250,
            base_delay_ms: 30,
            loss_ppm: 3_000,
            burst_in_ppm: 400,
            burst_out_ppm: 300_000,
            burst_shards: 14,
            stall_every_ms: 30_000,
            stall_ms: 250,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        // The trace's last and longest leg; the cell is elsewhere for half
        // the run, and one number cannot describe both.
        achievable_kbps: wall_respecting_kbps(18_000, 1, cap_1080p30()),
        blip_at_ms: None,
    }
}

/// Two sessions over one tunnel. `second_join_ms` and `second_fixed` decide
/// which shared-path case this is.
fn shared(name: &'static str, second_join_ms: u64, second_fixed: bool) -> Scenario {
    let mut first = wg_session();
    first.client.start_kbps = 20_000;
    let mut second = wg_session();
    second.join_ms = second_join_ms;
    second.client.automatic = !second_fixed;
    second.client.start_kbps = if second_fixed { 8_000 } else { 20_000 };
    Scenario {
        name,
        seed: 0x7A_5800,
        duration_ms: 150_000,
        link: LinkCfg {
            capacity: vec![(0, 18_000)],
            buffer_ms: 450,
            base_delay_ms: 10,
            loss_ppm: 5_000,
            ..LinkCfg::default()
        },
        sessions: vec![first, second],
        // Two sessions, one tunnel: half the path each.
        achievable_kbps: wall_respecting_kbps(18_000, 2, cap_1080p30()),
        blip_at_ms: None,
    }
}

pub(super) fn shared_two_auto() -> Scenario {
    shared("shared_two_auto", 0, false)
}

pub(super) fn shared_newcomer() -> Scenario {
    shared("shared_newcomer", 60_000, false)
}

pub(super) fn shared_fixed_plus_auto() -> Scenario {
    shared("shared_fixed_plus_auto", 0, true)
}

/// One of the two goes still for a minute. Its share is there to lend, and it
/// wants it back the moment the source produces frames again.
pub(super) fn shared_idle_lender() -> Scenario {
    let mut sc = shared("shared_idle_lender", 0, false);
    sc.sessions[1].host.content = vec![
        ContentPhase {
            until_ms: 45_000,
            ..ContentPhase::default()
        },
        ContentPhase {
            until_ms: 105_000,
            idle: true,
            ..ContentPhase::default()
        },
        ContentPhase::default(),
    ];
    sc
}

/// One of the two disconnects at a minute: the survivor is alone on the path
/// and the ceiling the group put on it has to go with the group.
pub(super) fn shared_leaver() -> Scenario {
    let mut sc = shared("shared_leaver", 0, false);
    sc.sessions[1].leave_ms = 60_000;
    sc
}

/// A desktop that goes still for 20 s, then moves again with one frame five
/// times normal size every 10 s.
pub(super) fn static_then_motion() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.host.content = vec![
        ContentPhase {
            until_ms: 20_000,
            ..ContentPhase::default()
        },
        ContentPhase {
            until_ms: 40_000,
            idle: true,
            ..ContentPhase::default()
        },
        ContentPhase {
            cut_every_ms: 10_000,
            cut_pct: 500,
            ..ContentPhase::default()
        },
    ];
    Scenario {
        name: "static_then_motion",
        seed: 0x7A_5900,
        duration_ms: 70_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 171_294,
        blip_at_ms: None,
    }
}

/// A game, then a near-still desktop, on a link that loses one packet in a
/// hundred. The busy windows teach the delivery norm; the still ones carry a
/// few small frames, so one repaired shard is heavy loss there.
pub(super) fn calm_desktop_lossy() -> Scenario {
    let s = tv_session(
        20_000,
        None,
        vec![
            ContentPhase {
                until_ms: 40_000,
                ..ContentPhase::default()
            },
            ContentPhase {
                active_pct: 6,
                fill_pct: 20,
                ..ContentPhase::default()
            },
        ],
    );
    Scenario {
        name: "calm_desktop_lossy",
        seed: 0x7A_C400,
        duration_ms: 120_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            loss_ppm: 10_000,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A source that never fills the wall-clock target: 21 % of a 165 Hz session's frames.
pub(super) fn frame_driven_35fps() -> Scenario {
    let mut s = tv_session(
        20_000,
        None,
        vec![ContentPhase {
            active_pct: 21,
            ..ContentPhase::default()
        }],
    );
    s.host.fps = 165;
    Scenario {
        name: "frame_driven_35fps",
        seed: 0x7A_5A00,
        duration_ms: 70_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 171_294,
        blip_at_ms: None,
    }
}

/// A host that never flags idle repeats: every window is wall-clock.
pub(super) fn old_host() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.host.headroom = false;
    s.host.marks_repeats = false;
    s.client.marks_repeats = false;
    s.host.content = vec![
        ContentPhase {
            until_ms: 25_000,
            ..ContentPhase::default()
        },
        ContentPhase {
            idle: true,
            ..ContentPhase::default()
        },
    ];
    Scenario {
        name: "old_host",
        seed: 0x7A_5B00,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 171_294,
        blip_at_ms: None,
    }
}

/// Wi-Fi interference: bursts of loss parity still covers, so no frame dies
/// and the whole signal is the repaired share. `ppm` names it.
fn wifi_loss(name: &'static str, loss_ppm: u32) -> Scenario {
    let mut s = tv_session(
        20_000,
        None,
        vec![ContentPhase {
            fill_pct: 78,
            active_pct: 88,
            ..ContentPhase::default()
        }],
    );
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    Scenario {
        name,
        seed: 0x7A_5F00 + u64::from(loss_ppm),
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            loss_ppm,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// Above `HEAVY_LOSS_PPM`: two windows of it are congestion.
pub(super) fn wifi_loss_heavy() -> Scenario {
    wifi_loss("wifi_loss_heavy", 25_000)
}

/// Above `SEVERE_LOSS_PPM`: one window of it is visible damage.
pub(super) fn wifi_loss_severe() -> Scenario {
    wifi_loss("wifi_loss_severe", 70_000)
}

/// A decoder whose latency rises with the rate until the cap latches, then
/// the hold and retreat bands take over. 4K165 on a fragile SoC: 6 060 µs of
/// budget, and past 60 Mbps every extra megabit costs 55 µs.
pub(super) fn decoder_knee() -> Scenario {
    let mut s = tv_session(
        20_000,
        None,
        vec![ContentPhase {
            fill_pct: 90,
            ..ContentPhase::default()
        }],
    );
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.decode = DecodeCfg {
        base_us: 1_200,
        jitter_us: 200,
        knee_kbps: 60_000,
        us_per_mbps: 55,
    };
    Scenario {
        name: "decoder_knee",
        seed: 0x7A_6000,
        duration_ms: 240_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A decoder that is slow at every rate: its latency never rises far enough
/// over its own floor to read as congestion, so the headroom bands are what
/// judge it — park at 80 % of the frame budget, retreat a notch at 90 %, and
/// the retreat stands only if the latency follows the rate down.
pub(super) fn decoder_headroom() -> Scenario {
    let mut sc = decoder_knee();
    sc.name = "decoder_headroom";
    sc.seed = 0x7A_6600;
    sc.sessions[0].client.decode = DecodeCfg {
        base_us: 4_900,
        jitter_us: 60,
        knee_kbps: 100_000,
        us_per_mbps: 10,
    };
    sc
}

/// A decoder with a fixed cost and a rate-driven one, after HEVC at 4K120 on a PS5: 5.8 ms a
/// picture on average plus 0.034 ms per Mbit/s on the wire, so the budget runs out near 74
/// Mbit/s. A notch's answer shrinks with the rate and the floor never moves, so the last
/// notches read as nothing on their own.
pub(super) fn decoder_slope() -> Scenario {
    let mut sc = decoder_knee();
    sc.name = "decoder_slope";
    sc.seed = 0x7A_6800;
    sc.link.capacity = vec![(0, 800_000)];
    sc.achievable_kbps = 40_000;
    let s = &mut sc.sessions[0];
    s.host.fps = 120;
    s.client.refresh_hz = 120;
    s.client.stream_cap_kbps = 650_000;
    s.client.probe_target_kbps = Some(320_000);
    s.client.decode = DecodeCfg {
        base_us: 5_050,
        jitter_us: 1_500,
        knee_kbps: 0,
        us_per_mbps: 34,
    };
    sc
}

/// A decoder that returns a picture when the next one is fed and holds no queue. HEVC at
/// 3440×1440 60 on a Realtek TV box takes one refresh, 13.6 ms and 0.085 ms per Mbit/s on the
/// wire, and keeps up at every rate its port carries: 30 ms against a 16.7 ms budget at 2
/// Mbit/s as at 20.
pub(super) fn decoder_pipeline() -> Scenario {
    let mut sc = lan("decoder_pipeline", 500_000, 60);
    sc.seed = 0x7A_6900;
    sc.duration_ms = 240_000;
    sc.blip_at_ms = None;
    // Where the rate adds 80 % of a period.
    sc.achievable_kbps = 157_000;
    let c = &mut sc.sessions[0].client;
    c.decode = DecodeCfg {
        base_us: 13_600,
        jitter_us: 800,
        knee_kbps: 0,
        us_per_mbps: 85,
    };
    c.decode_holds = true;
    sc
}

/// The same decoder with its hold gone: 14 ms of a 16.7 ms budget at the opening rate, from
/// a decoder measured to work several pictures at once that declares room for half again
/// the stream.
pub(super) fn decoder_declared_spare() -> Scenario {
    let mut sc = decoder_pipeline();
    sc.name = "decoder_declared_spare";
    let c = &mut sc.sessions[0].client;
    // 14.0 to 14.8 ms at 20 Mbit/s: inside the hold band, under the retreat band.
    c.decode.base_us = 12_300;
    c.decode_holds = false;
    c.decode_stages = true;
    c.decoder_spare = true;
    sc
}

/// The same decoder under a source at 15 fps for its first 20 s, then full rate: the wait for
/// the next picture is four refreshes, 80 ms of latency that is the source's gap.
pub(super) fn decoder_pipeline_slow_source() -> Scenario {
    let mut sc = decoder_pipeline();
    sc.name = "decoder_pipeline_slow_source";
    sc.seed = 0x7A_6A00;
    sc.sessions[0].host.content = vec![
        ContentPhase {
            until_ms: 20_000,
            active_pct: 25,
            ..ContentPhase::default()
        },
        ContentPhase::default(),
    ];
    sc
}

/// A decoder over its budget at every rate: H.264 at 4K120 on a PS5 takes 9-17 ms a
/// picture against 8.3 ms, at 20 Mbit/s as at 2. Its queue is shed every two seconds
/// whatever the rate, so the rate is not the lever, and a cut buys only a worse picture.
pub(super) fn decoder_overrun() -> Scenario {
    let mut sc = decoder_knee();
    sc.name = "decoder_overrun";
    sc.seed = 0x7A_6700;
    let s = &mut sc.sessions[0];
    s.host.fps = 120;
    s.client.refresh_hz = 120;
    s.client.decode = DecodeCfg {
        base_us: 9_000,
        jitter_us: 8_000,
        knee_kbps: u32::MAX,
        us_per_mbps: 0,
    };
    sc
}

/// A decoder that stops showing pictures 2 s in, as video starts, on a link with room:
/// it reports no decode time and asks for a re-anchor every 500 ms with nothing lost.
/// A lower rate cannot feed it, so the session takes the rate its ramp measured.
pub(super) fn starved_decoder() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.starved_from_ms = Some(2_000);
    Scenario {
        name: "starved_decoder",
        seed: 0x7A_7F00,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A decoder that rebuilds three times on a link with room, as a wedged tvOS presenter does:
/// each rebuild shows nothing for 2.5 s and asks for a keyframe on every pass, with nothing
/// lost. A lower rate rebuilds nothing, so the session keeps the rate its ramp measured.
pub(super) fn decoder_rebuilds() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.decoder_rebuilds = vec![(20_000, 2_500), (23_000, 2_500), (26_000, 2_500)];
    Scenario {
        name: "decoder_rebuilds",
        seed: 0x7A_7F10,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A Wi-Fi client 50 ms from its host whose wall clock steps by `step_us` at 30 s, on a
/// link that loses nothing. Every delay reading is off by the step until a re-sync
/// measures the offset again: at `resyncs_ms`, or the one a no-op clock flush asks for.
fn wifi_clock_step(name: &'static str, step_us: i64, resyncs_ms: Vec<u64>) -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.clock_steps = vec![(30_000, step_us)];
    s.client.resyncs_ms = resyncs_ms;
    Scenario {
        name,
        seed: 0x7A_8000,
        duration_ms: 75_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 50,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A step back the readings stay positive through, so the delay floor learns it. The
/// re-sync 2 s later puts every reading back up by 40 ms.
pub(super) fn wifi_clock_step_back() -> Scenario {
    wifi_clock_step("wifi_clock_step_back", -40_000, vec![32_000])
}

/// A step forward past the clock-based jump-to-live: its flush finds nothing local and
/// asks for the re-sync.
pub(super) fn wifi_clock_step_forward() -> Scenario {
    wifi_clock_step("wifi_clock_step_forward", 450_000, Vec::new())
}

/// A link that falls out from under the session: 245 Mbps to 2.5, with a
/// 400 ms buffer in front of it. Every window after it is starved, and the
/// frames that do arrive arrive late.
pub(super) fn starved_client() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    Scenario {
        name: "starved_client",
        seed: 0x7A_6100,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000), (10_000, 2_500)],
            buffer_ms: 400,
            base_delay_ms: 20,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        // What is left after the link falls out from under the session.
        achievable_kbps: wall_respecting_kbps(2_500, 1, cap_4k165()),
        blip_at_ms: None,
    }
}

/// An encoder taking 60 ms a frame on a link with room to spare: delivery is
/// a tenth of the target with nothing lost, which is the case the starvation
/// guard exists for — `encode_us` averaged over sixteen frames a second
/// describes the interruption, not the rate.
pub(super) fn encoder_stalled() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.loaded_encode_us = 60_000;
    s.host.loaded_from_ms = 15_000;
    s.host.encode_swing_us = 12_000;
    Scenario {
        name: "encoder_stalled",
        seed: 0x7A_6700,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// nv54 at 4K97 on a clean 1 GbE link: decode time is 8–12 ms at every rate against a
/// 10 309 µs budget, the window means wandering. The rate is not the lever, so a window
/// under the one that tripped a retreat is the noise coming back down, not an answer.
pub(super) fn decoder_noise() -> Scenario {
    let mut sc = lan("decoder_noise", 1_000_000, 97);
    sc.seed = 0x7A_8100;
    sc.duration_ms = 150_000;
    sc.blip_at_ms = None;
    let c = &mut sc.sessions[0].client;
    c.decode = DecodeCfg {
        base_us: 8_000,
        jitter_us: 0,
        knee_kbps: u32::MAX,
        us_per_mbps: 0,
    };
    c.decode_swing_us = 4_000;
    c.decode_swing_ms = 750;
    sc
}

/// A decoder warming up: 85 % of a 165 Hz budget for the first three windows after the
/// first frame, half of it at every rate after that. MediaCodec does this on a G Cloud;
/// the warm-up is the decoder's, not the rate's. No ramp, so video opens at the
/// Welcome's rate, as on a host that served the ramp too late.
pub(super) fn decoder_warmup() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.decode = DecodeCfg {
        base_us: 3_000,
        jitter_us: 60,
        knee_kbps: u32::MAX,
        us_per_mbps: 0,
    };
    s.client.decode_warmup = (2_250, 5_150);
    Scenario {
        name: "decoder_warmup",
        seed: 0x7A_8200,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// One window's frames carry a 270 ms encode stamp, as an Apple TV's host stamped the
/// first AUs after a 4.3 s source silence, and the window after it is clean. The
/// encoder never slowed, so a lower rate answers nothing.
pub(super) fn encoder_stall_stamp() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.encode_stamp = (30_200, 30_400, 270_000);
    Scenario {
        name: "encoder_stall_stamp",
        seed: 0x7A_8300,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A cut, then a still desktop, then motion: the first active window after
/// four repeat-only ones re-arms slow start.
pub(super) fn idle_then_motion() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.content = vec![
        ContentPhase {
            until_ms: 20_000,
            ..ContentPhase::default()
        },
        // Long enough that a shorter proven bucket would forget the rate
        // this session had already held.
        ContentPhase {
            until_ms: 45_000,
            idle: true,
            ..ContentPhase::default()
        },
        ContentPhase::default(),
    ];
    Scenario {
        name: "idle_then_motion",
        seed: 0x7A_6200,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: Some(15_000),
    }
}

/// A host that never answers a `SetBitrate`: after `MAX_UNACKED` unanswered
/// requests the controller goes quiet for the session.
pub(super) fn host_never_acks() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.host.acks = false;
    Scenario {
        name: "host_never_acks",
        seed: 0x7A_6300,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// A session whose refresh the host never named. Encode and decode
/// thresholds fall back to their absolute durations instead of frame
/// budgets, which is the only way those four constants are reached.
pub(super) fn unknown_refresh() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.refresh_hz = 0;
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    s.client.decode = DecodeCfg {
        base_us: 4_000,
        jitter_us: 500,
        knee_kbps: 40_000,
        us_per_mbps: 1_800,
    };
    Scenario {
        name: "unknown_refresh",
        seed: 0x7A_6400,
        duration_ms: 120_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 168_000,
        blip_at_ms: None,
    }
}

/// The same session with a decoder that falls off a cliff instead of a
/// slope: without a frame budget the severe tier is an absolute 45 ms, and
/// this is the only way to reach it.
pub(super) fn unknown_refresh_knee() -> Scenario {
    let mut sc = unknown_refresh();
    sc.name = "unknown_refresh_knee";
    sc.seed = 0x7A_6800;
    sc.sessions[0].client.decode.us_per_mbps = 4_000;
    sc
}

/// A host pipeline rebuild mid-session, answered with an intra-refresh wave
/// instead of an IDR.
///
/// The window the stall lands in is discarded; the client is left without a
/// reference and asks every 100 ms until a recovery point lands 600 ms later.
/// Nothing on the link moved, so those asks are the whole of the next window's
/// evidence — the case `RECOVERY_KF_BAD` and `RECOVERY_KF_SEVERE` judge,
/// outside any capacity burst. Where in its window the stall falls decides how
/// much of the wave the discarded one swallows.
fn host_rebuild(name: &'static str, seed: u64, start_kbps: u32, rebuild_at_ms: u64) -> Scenario {
    let mut s = tv_session(
        start_kbps,
        Some((0, 171_294)),
        vec![ContentPhase {
            fill_pct: 80,
            active_pct: 88,
            ..ContentPhase::default()
        }],
    );
    s.host.recovery_ms = 600;
    s.client.rebuild_at_ms = Some(rebuild_at_ms);
    Scenario {
        name,
        seed,
        duration_ms: 40_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: 171_294,
        blip_at_ms: None,
    }
}

/// A stall 100 ms before the window boundary: five asks land in the judged
/// window, which is severe on one window.
pub(super) fn host_rebuild_stall() -> Scenario {
    host_rebuild("host_rebuild_stall", 0x7A_6900, 171_294, 20_150)
}

/// The same stall earlier in its window, on a session still climbing: the
/// discarded window swallows most of the wave and three asks reach the judged
/// one. Under the severe bar, at `RECOVERY_KF_BAD` — enough to end slow
/// start, which is the whole of what it costs.
///
/// Where the stall falls inside its window is the whole scenario, so the
/// offset follows the window phase; an offset that lands six asks in the
/// judged window is the sibling row's case, not this one's.
pub(super) fn host_rebuild_wave() -> Scenario {
    host_rebuild("host_rebuild_wave", 0x7A_7000, 20_000, 4_550)
}

/// The probe declined or refused: no ceiling was ever learned, so the
/// negotiated start is the whole authority.
pub(super) fn no_ramp() -> Scenario {
    Scenario {
        name: "no_ramp",
        seed: 0x7A_5C00,
        duration_ms: 60_000,
        link: LinkCfg {
            capacity: vec![(0, 400_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            ..LinkCfg::default()
        },
        sessions: vec![SessionCfg {
            join_ms: 0,
            leave_ms: u64::MAX,
            host: HostCfg {
                fps: 60,
                content: full(),
                ..HostCfg::default()
            },
            client: ClientCfg {
                start_kbps: 20_000,
                refresh_hz: 60,
                stream_cap_kbps: stream_ceiling_kbps(1920, 1080, 60, Codec::H264, 8, 0),
                probe: false,
                ..ClientCfg::default()
            },
        }],
        achievable_kbps: 20_000,
        blip_at_ms: None,
    }
}

/// A bring-up faster than the ramp: video arrives with the measurement two
/// or three steps in, so the client holds a floor under the link and nothing
/// about its wall. Both of these links have one.
fn ramp_cut_short(name: &'static str, seed: u64, mut sc: Scenario, bringup_ms: u64) -> Scenario {
    sc = with_ramp(sc);
    sc.name = name;
    sc.seed = seed;
    for s in &mut sc.sessions {
        s.host.bringup_ms = s.join_ms + bringup_ms;
    }
    sc
}

/// The G5's AP, measured two steps in: a 245 Mbps wall the ramp never saw.
pub(super) fn ramp_cut_short_wifi() -> Scenario {
    ramp_cut_short(
        "ramp_cut_short_wifi",
        0x7A_7200,
        wifi_tv_probe_damage(),
        120,
    )
}

/// Klos54's tunnel, measured two steps in: a 12.5 Mbps wall, unseen.
pub(super) fn ramp_cut_short_wan() -> Scenario {
    ramp_cut_short(
        "ramp_cut_short_wan",
        0x7A_7300,
        wan_wg_12(0x7A_5500, 180_000),
        90,
    )
}

/// 4K120 on 1 GbE at both ports, measured two steps in: no burst follows a wired ramp,
/// so nothing but the ceiling the cut-short ramp leaves bounds the climb.
pub(super) fn lan_1g_cut_short() -> Scenario {
    let mut sc = lan_1g();
    sc.sessions[0].client.ports = Some((1_000, 1_000));
    ramp_cut_short("lan_1g_cut_short", 0x7A_8000, sc, 120)
}

/// The rig's `fixed_100m`: a fixed 80 Mbit/s 1080p60 stream over a 93 Mbit/s hop with a
/// switch's 10 ms queue. The rate is the player's; `L` is the only thing to learn.
fn fixed_100m() -> Scenario {
    let mut sc = lan("fixed_100m", 93_000, 60);
    sc.duration_ms = 20_000;
    sc.link.buffer_ms = 10;
    sc.achievable_kbps = 80_000;
    sc.blip_at_ms = None;
    let c = &mut sc.sessions[0].client;
    c.start_kbps = 80_000;
    c.automatic = false;
    c.stream_cap_kbps = stream_ceiling_kbps(1920, 1080, 60, Codec::H265, 8, 0);
    sc
}

/// The 4K165 PyroWave pin, 1.6 bpp 4:2:0 8-bit (`resolve_bitrate_kbps_for`).
const PYROWAVE_PIN_KBPS: u32 = 2_189_721;

/// The 4K165 PyroWave floor, 0.5 bpp 4:2:0 8-bit.
fn pyrowave_floor_kbps() -> u32 {
    let mode = crate::config::Mode {
        width: 3840,
        height: 2160,
        refresh_hz: 165,
        refresh_mhz: 0,
    };
    crate::pyrowave::kbps_for(&mode, false, 8, crate::pyrowave::BPP_FLOOR)
}

/// A PyroWave session at an explicit rate: the pin is the rate, and the ramp
/// only checks whether it fits. A pin is never shared, so the governor reads
/// it as fixed.
fn pyrowave_session() -> SessionCfg {
    SessionCfg {
        join_ms: 0,
        leave_ms: u64::MAX,
        host: HostCfg {
            fps: 165,
            audio_kbps: 512,
            content: full(),
            ramp: true,
            bringup_ms: BRINGUP_MS,
            pinned: true,
            ..HostCfg::default()
        },
        client: ClientCfg {
            start_kbps: PYROWAVE_PIN_KBPS,
            refresh_hz: 165,
            audio_kbps: 512,
            ramp: true,
            automatic: false,
            pin_kbps: Some(PYROWAVE_PIN_KBPS),
            ..ClientCfg::default()
        },
    }
}

/// The 2.5 GbE case the pin outruns: the ramp trips the wall, and the pin stays.
/// The wall sets `L`; a Fixed rate is the player's.
pub(super) fn pyrowave_fixed_wall() -> Scenario {
    Scenario {
        name: "pyrowave_fixed_wall",
        seed: 0x7A_7900,
        duration_ms: 30_000,
        link: LinkCfg {
            capacity: vec![(0, 2_500_000)],
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![pyrowave_session()],
        // The pin itself: the wall moved nothing.
        achievable_kbps: PYROWAVE_PIN_KBPS,
        blip_at_ms: None,
    }
}

/// A bring-up faster than the ramp: video arrives three or four steps in, so
/// nothing was measured — and the pin stands. The cut-short tail must not arm
/// the beside-video burst either: a pinned session has no ceiling for it to
/// set, so no window is ever discarded.
pub(super) fn pyrowave_pin_holds() -> Scenario {
    let mut sc = Scenario {
        name: "pyrowave_pin_holds",
        seed: 0x7A_7A00,
        duration_ms: 30_000,
        link: LinkCfg {
            capacity: vec![(0, 10_000_000)],
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![pyrowave_session()],
        // The pin itself: nothing moved it.
        achievable_kbps: PYROWAVE_PIN_KBPS,
        blip_at_ms: None,
    };
    sc.sessions[0].host.bringup_ms = 200;
    sc
}

/// An Automatic PyroWave session: the controller adapts between the floor
/// and the host's pin, and the host grants what it asks. Every frame is
/// intra, so a recovery frame costs no more than any other.
fn pyrowave_auto_session() -> SessionCfg {
    let mut s = pyrowave_session();
    s.host.pinned = false;
    s.host.idr_pct = 100;
    s.client.automatic = true;
    s.client.pin_kbps = None;
    s.client.floor_kbps = Some(pyrowave_floor_kbps());
    s.client.stream_cap_kbps = PYROWAVE_PIN_KBPS;
    s
}

/// One Automatic PyroWave session over `capacity`, a LAN's buffer and delay.
fn pyrowave_auto(
    name: &'static str,
    seed: u64,
    duration_ms: u64,
    capacity: Vec<(u64, u32)>,
    achievable_kbps: u32,
) -> Scenario {
    Scenario {
        name,
        seed,
        duration_ms,
        link: LinkCfg {
            capacity,
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![pyrowave_auto_session()],
        achievable_kbps,
        blip_at_ms: None,
    }
}

/// 10 GbE: nothing walls under the pin, so the session climbs to it.
pub(super) fn pyrowave_auto_10g() -> Scenario {
    pyrowave_auto(
        "pyrowave_auto_10g",
        0x7A_7B00,
        60_000,
        vec![(0, 10_000_000)],
        PYROWAVE_PIN_KBPS,
    )
}

/// 2.5 GbE, under the pin: the ramp's wall licenses `0.7 ×` the link.
pub(super) fn pyrowave_auto_2g5_wall() -> Scenario {
    pyrowave_auto(
        "pyrowave_auto_2g5_wall",
        0x7A_7C00,
        60_000,
        vec![(0, 2_500_000)],
        wall_ceiling_kbps(2_500_000),
    )
}

/// 2.5 GbE between two Ethernet ports: the pin fits a tenth under the ramp's wall, so the
/// wall licenses the whole pin.
pub(super) fn pyrowave_auto_2g5_wired() -> Scenario {
    let mut sc = pyrowave_auto(
        "pyrowave_auto_2g5_wired",
        0x7A_7C01,
        60_000,
        vec![(0, 2_500_000)],
        PYROWAVE_PIN_KBPS,
    );
    sc.sessions[0].client.ports = Some((2_500, 10_000));
    sc
}

/// The wall moves under the pin: 10 GbE, 1.5 Gbit/s from 60 s, 10 GbE again
/// from 120 s. 2.5 GbE would carry the 4K165 pin and move nothing.
pub(super) fn pyrowave_auto_wall_moves() -> Scenario {
    pyrowave_auto(
        "pyrowave_auto_wall_moves",
        0x7A_7D00,
        180_000,
        vec![(0, 10_000_000), (60_000, 1_500_000), (120_000, 10_000_000)],
        PYROWAVE_PIN_KBPS,
    )
}

/// A link under the floor: the session can only hold the floor.
pub(super) fn pyrowave_auto_floor() -> Scenario {
    pyrowave_auto(
        "pyrowave_auto_floor",
        0x7A_7E00,
        60_000,
        vec![(0, 500_000)],
        pyrowave_floor_kbps(),
    )
}

/// Automatic PyroWave putting 1.2× its target on the wire, as the PS5's did
/// (1.16–1.23 in `klog-round3a-pf.txt`), behind a 1.2 Gbit/s wall from 20 s
/// with a 200 ms queue. The ramp ran on 10 GbE, so the cuts' marks are what
/// learn the wall, and a cap in wire units puts the queue back every cycle.
pub(super) fn pyrowave_wire_over_target() -> Scenario {
    let mut sc = pyrowave_auto(
        "pyrowave_wire_over_target",
        0x7A_8000,
        180_000,
        vec![(0, 10_000_000), (20_000, 1_200_000)],
        // The wall in target units.
        1_000_000,
    );
    sc.link.buffer_ms = 200;
    sc.sessions[0].host.content = vec![ContentPhase {
        fill_pct: 120,
        ..ContentPhase::default()
    }];
    sc
}

/// A ramp-measured cap on a clean link, then one 500 ms host stall with
/// nothing lost. The stall's backlog lands and flushes in the window after
/// it starts, which delivers 55 % of the rate: an interruption, not a
/// reading of the wall.
pub(super) fn cap_stall_window() -> Scenario {
    let mut s = tv_session(20_000, None, full());
    s.client.probe_target_kbps = Some(WEBOS_PROBE_KBPS);
    Scenario {
        name: "cap_stall_window",
        seed: 0x7A_8100,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            // Deep enough to hold the stall's backlog: nothing is lost.
            buffer_ms: 500,
            base_delay_ms: 3,
            hiccups: vec![(40_060, 500)],
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: wall_respecting_kbps(245_000, 1, cap_4k165()),
        blip_at_ms: None,
    }
}

/// A host that advertises the ramp and then answers no step: the client
/// waits out the step deadline, learns nothing, and opens on the authority
/// that no measurement leaves it.
pub(super) fn ramp_unanswered() -> Scenario {
    let mut sc = wifi_tv();
    sc.name = "ramp_unanswered";
    sc.seed = 0x7A_7100;
    sc.sessions[0].host.answers_probes = false;
    sc
}

/// Ten minutes of 5120×1440@240 on a 2 GbE path: the cost model's worst
/// case, ~144 000 frames of ~490 shards each. Not in the baseline table — it
/// exists to bound the simulator's own runtime.
pub(super) fn fat_pipe_10min() -> Scenario {
    let cap = stream_ceiling_kbps(5120, 1440, 240, Codec::H265, 8, 0);
    Scenario {
        name: "fat_pipe_10min",
        seed: 0x7A_5D00,
        duration_ms: 600_000,
        link: LinkCfg {
            capacity: vec![(0, 2_000_000)],
            buffer_ms: 20,
            base_delay_ms: 1,
            ..LinkCfg::default()
        },
        sessions: vec![SessionCfg {
            join_ms: 0,
            leave_ms: u64::MAX,
            host: HostCfg {
                fps: 240,
                audio_kbps: 512,
                content: full(),
                ..HostCfg::default()
            },
            client: ClientCfg {
                start_kbps: 20_000,
                refresh_hz: 240,
                stream_cap_kbps: cap,
                audio_kbps: 512,
                ..ClientCfg::default()
            },
        }],
        achievable_kbps: 1_300_000,
        blip_at_ms: None,
    }
}

/// A 120 Hz session parked on clean 245 Mbit/s Wi-Fi whose content changes
/// for ten seconds from 40 s. Inside the change, at `burst_ms`, one Wi-Fi
/// burst: an airtime stall of `stall_ms` and the frame it kills.
fn wifi_content_change(
    name: &'static str,
    seed: u64,
    change: ContentPhase,
    burst_ms: u64,
    stall_ms: u64,
) -> Scenario {
    let mut s = tv_session(
        20_000,
        None,
        vec![
            ContentPhase {
                until_ms: 40_000,
                ..ContentPhase::default()
            },
            ContentPhase {
                until_ms: 50_000,
                ..change
            },
            ContentPhase::default(),
        ],
    );
    s.host.fps = 120;
    s.client.refresh_hz = 120;
    s.client.stream_cap_kbps = stream_ceiling_kbps(3840, 2160, 120, Codec::H265, 8, 0);
    Scenario {
        name,
        seed,
        duration_ms: 90_000,
        link: LinkCfg {
            capacity: vec![(0, 245_000)],
            buffer_ms: 60,
            base_delay_ms: 3,
            hiccups: vec![(burst_ms, stall_ms)],
            ..LinkCfg::default()
        },
        sessions: vec![s],
        achievable_kbps: wall_respecting_kbps(245_000, 1, u32::MAX),
        blip_at_ms: Some(burst_ms),
    }
}

/// A GPU-heavy scene: the source drops to 70 of 120 fps at the same fill,
/// and a 150 ms burst lands 1.5 s into it.
pub(super) fn wifi_fps_dip() -> Scenario {
    let dip = ContentPhase {
        active_pct: 59,
        ..ContentPhase::default()
    };
    wifi_content_change("wifi_fps_dip", 0x7A_D700, dip, 41_500, 150)
}

/// A menu at full frame rate whose frames fill a fifth of their allowance,
/// and a 200 ms burst 5 s into it.
pub(super) fn wifi_menu_fill() -> Scenario {
    let menu = ContentPhase {
        fill_pct: 20,
        ..ContentPhase::default()
    };
    wifi_content_change("wifi_menu_fill", 0x7A_D800, menu, 45_000, 200)
}

/// Every scenario the baseline pins, in table order.
///
/// Every row but `old_host` and `decoder_warmup` runs against a host that
/// serves the ramp; the seven calibrations run a second time against one that
/// does not, because what they replay are field sessions from before it
/// existed. The two WAN paths run again at the tail with each loss repair
/// (`_nack`, `_ack`).
pub(super) fn all() -> Vec<Scenario> {
    let mut table: Vec<Scenario> = vec![
        lan_10g(),
        lan_1g(),
        lan_head_loss(),
        lan_tail_parity_loss(),
        lan_1g_two_ports(),
        lan_lone_dead_frame(),
        wifi_good(),
        wifi_tv(),
        wan_wg_12(0x7A_5500, 180_000),
        lte_variable(),
        shared_two_auto(),
        shared_newcomer(),
        shared_fixed_plus_auto(),
        shared_idle_lender(),
        shared_leaver(),
        gpu_saturated(),
        static_then_motion(),
        frame_driven_35fps(),
        old_host(),
        no_ramp(),
        slow_start_spent(),
        wifi_tv_probe_damage(),
        wifi_loss_heavy(),
        wifi_loss_severe(),
        decoder_knee(),
        starved_client(),
        idle_then_motion(),
        host_never_acks(),
        unknown_refresh(),
        wifi_tv_probe_stalled(),
        decoder_headroom(),
        decoder_overrun(),
        decoder_slope(),
        decoder_pipeline(),
        decoder_pipeline_slow_source(),
        decoder_declared_spare(),
        encoder_stalled(),
        unknown_refresh_knee(),
        host_rebuild_stall(),
        host_rebuild_wave(),
        encoder_weak(),
        host_cadence_refusal(),
        ramp_unanswered(),
        ramp_cut_short_wifi(),
        ramp_cut_short_wan(),
        wan_brownout(),
        wan_ramp_reads_low(),
        wan_lift_overshoot(),
        wifi_content_bound(),
        wan_shallow_wall(),
        wan_lone_loss(),
        wifi_tail_hold(),
    ]
    .into_iter()
    // `old_host` is the host that has none of this: it stays as it is.
    .map(|sc| {
        if sc.name == "old_host" {
            sc
        } else {
            with_ramp(sc)
        }
    })
    .collect();
    table.push(legacy(wifi_tv(), "wifi_tv_legacy"));
    table.push(legacy(wifi_good(), "wifi_good_legacy"));
    table.push(legacy(slow_start_spent(), "slow_start_spent_legacy"));
    table.push(legacy(gpu_saturated(), "gpu_saturated_legacy"));
    table.push(legacy(wan_wg_12(0x7A_5500, 180_000), "wan_wg_12_legacy"));
    table.push(legacy(
        wifi_tv_probe_damage(),
        "wifi_tv_probe_damage_legacy",
    ));
    table.push(legacy(
        wifi_tv_probe_stalled(),
        "wifi_tv_probe_stalled_legacy",
    ));
    // Four more in both shapes: a measured session runs where the rebuild's
    // asks stay under the severe bar and has no slow start left to re-arm, so
    // the old-host shape is the only witness the mutation sweep has for
    // `RECOVERY_KF_SEVERE`, `DECODE_SEVERE_US`, `DECODE_CAP_SIMILAR_DIV` and
    // `IDLE_WINDOWS_TO_REARM`.
    table.push(legacy(host_rebuild_stall(), "host_rebuild_stall_legacy"));
    table.push(legacy(decoder_knee(), "decoder_knee_legacy"));
    table.push(legacy(
        unknown_refresh_knee(),
        "unknown_refresh_knee_legacy",
    ));
    table.push(legacy(idle_then_motion(), "idle_then_motion_legacy"));
    // The Fixed PyroWave pair: new rows at the tail so the baseline stays
    // append-only.
    table.push(pyrowave_fixed_wall());
    table.push(pyrowave_pin_holds());
    table.push(with_ramp(calm_desktop_lossy()));
    let wan = || wan_wg_12(0x7A_5500, 180_000);
    for (sc, name, repair) in [
        (wan_lone_loss(), "wan_lone_loss_nack", Repair::Nack),
        (wan_lone_loss(), "wan_lone_loss_ack", Repair::Ack),
        (wan(), "wan_wg_12_nack", Repair::Nack),
        (wan(), "wan_wg_12_ack", Repair::Ack),
    ] {
        table.push(repairing(sc, name, repair));
    }
    table.push(pyrowave_auto_10g());
    table.push(pyrowave_auto_2g5_wall());
    table.push(pyrowave_auto_2g5_wired());
    table.push(pyrowave_auto_wall_moves());
    table.push(pyrowave_auto_floor());
    table.push(with_ramp(starved_decoder()));
    table.push(lan_1g_cut_short());
    table.push(with_ramp(decoder_rebuilds()));
    table.push(pyrowave_wire_over_target());
    table.push(with_ramp(cap_stall_window()));
    table.push(with_ramp(wifi_fps_dip()));
    table.push(with_ramp(wifi_menu_fill()));
    table.push(with_ramp(wifi_clock_step_back()));
    table.push(with_ramp(wifi_clock_step_forward()));
    table.push(with_ramp(decoder_noise()));
    table.push(decoder_warmup());
    table.push(with_ramp(encoder_stall_stamp()));
    for sc in [
        encode_knee_175(),
        encode_steep_knee(),
        encode_gpu_load_flat(),
        encode_gpu_load_rate(),
        encode_bursty(),
        encode_slow_at_idle(),
    ] {
        table.push(with_ramp(sc));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::super::{Run, WindowRec};
    use super::*;

    /// Field steps from the 09-16 trace, 19:55:46–19:56:08.
    const C1_FIELD: [u32; 12] = [
        25_247, 35_059, 41_852, 48_443, 56_240, 65_434, 74_038, 88_523, 103_536, 131_763, 166_388,
        171_294,
    ];

    /// The three rows that read loss positions and port facts: head loss wakes the shape
    /// and costs no cut; tail parity loss takes `L` down a notch with no frame lost; two
    /// 1 GbE ports set `L` at 1 Gbit/s before anything is measured, and a ramp the stream
    /// bounded leaves it there.
    #[test]
    fn head_loss_wakes_tail_loss_notches_and_ports_set_the_link() {
        let r = run(&with_ramp(lan_head_loss()));
        let wake = r.shapes[0]
            .iter()
            .find(|(_, s)| *s == crate::abr::Shape::Wake as u8)
            .map(|&(t, _)| t);
        let heads = |w: &[WindowRec]| w.iter().all(|w| w.head >= crate::abr::verdict::HEAD_MIN);
        let second = r.windows[0]
            .windows(2)
            .find(|pair| heads(pair))
            .map(|pair| pair[1].t_ms);
        assert_eq!(wake, second, "awake at the second window of head loss");
        assert_eq!(r.metrics.cuts_per_10min, 0);

        let r = run(&with_ramp(lan_tail_parity_loss()));
        let ramped = r.links[0][1].1;
        assert_eq!(r.links[0][2].1, ramped - ramped / 8, "{:?}", r.links[0]);
        assert_eq!((r.repair.lost, r.metrics.cuts_per_10min), (0, 0));

        let r = run(&with_ramp(lan_1g_two_ports()));
        assert_eq!(r.links[0], [(0, 1_000_000)]);
    }

    /// The startup burst measures the link and nothing else: the ceiling it
    /// leaves is 0.7 × what the client received, bounded by the stream shape.
    #[test]
    fn the_startup_probe_sets_a_ceiling_from_what_it_delivered() {
        let sc = lan_1g();
        let cap = stream_ceiling_kbps(3840, 2160, 120, Codec::H265, 8, 0);
        let target = crate::abr::probe::probe_target_kbps(cap);
        assert_eq!(target, 1_492_992, "twice the 4K120 stream cap");
        let want = (1_000_000u64.min(u64::from(target)) * 7 / 10).min(u64::from(cap)) as u32;
        let r = run(&sc);
        let ceiling = r.steps().into_iter().max().expect("the session climbs");
        assert!(
            ceiling * 10 >= want * 9 && ceiling <= want,
            "{ceiling} kbps against 0.7 × the 1 GbE link's {want}"
        );
    }

    /// The bring-up ramp's arithmetic, on three links whose answers differ:
    /// a 1 GbE wall above what the stream can use, a 12.5 Mbps wall three
    /// steps in, and the G5's Wi-Fi.
    ///
    /// Steps, bytes and milliseconds are pinned here rather than in the
    /// baseline, which cannot see them: what the measurement costs the link
    /// is the whole point of replacing the burst. A wall costs one step more
    /// than the rate that found it — a lossless refusal is asked again before
    /// it is believed.
    #[test]
    fn the_bring_up_ramp_measures_each_link_and_stops() {
        // Scenario · wall · steps · rates asked · payload KB · ms.
        for (sc, wall, steps, first, last, max_kb, max_ms) in [
            (with_ramp(lan_1g()), false, 9, 5_000, 1_066_423, 7_400, 900),
            (
                with_ramp(wan_wg_12(0x7A_5500, 180_000)),
                true,
                4,
                5_000,
                20_000,
                180,
                300,
            ),
            (
                with_ramp(wifi_tv_probe_damage()),
                true,
                8,
                5_000,
                320_000,
                3_100,
                700,
            ),
        ] {
            let name = sc.name;
            let r = run(&sc);
            let t = &r.ramps[0];
            let (at_ms, s) = t.done.expect("the ramp stops on its own");
            assert_eq!(s.wall, wall, "{name}: wall={}", s.wall);
            assert_eq!(s.steps, steps, "{name}: {:?}", t.asks);
            assert_eq!(t.asks.first().map(|a| a.1), Some(first), "{name}");
            assert_eq!(t.asks.last().map(|a| a.1), Some(last), "{name}");
            assert!(
                s.asked_bytes / 1_000 <= max_kb,
                "{name}: the ramp asked for {} KB",
                s.asked_bytes / 1_000
            );
            assert!(at_ms <= max_ms, "{name}: the ramp took {at_ms} ms");
            // A wall is one mark toward the link cap; nothing else is.
            let marked = r.windows[0].first().map(|w| w.link_mark_kbps);
            assert_eq!(
                marked == Some(s.proven_kbps),
                wall,
                "{name}: ramp marked {marked:?} of {}",
                s.proven_kbps
            );
            // L4: all of it is over before the first frame exists.
            assert!(
                at_ms < BRINGUP_MS,
                "{name}: the ramp ran {at_ms} ms into a {BRINGUP_MS} ms bring-up"
            );
        }
    }

    /// The Fixed pair: a PyroWave pin is the player's rate, so neither a measured
    /// wall nor a ramp that measured nothing moves it.
    ///
    /// `pyrowave_fixed_wall` is the 2.5 GbE case: the 1.6 bpp pin overbooks the
    /// link, the ramp trips the wall and sets `L`, and no ask goes out.
    /// `pyrowave_pin_holds` is the same session on a fast bring-up:
    /// video ends the ramp a few steps in, nothing was measured, the pin
    /// stands for the whole session — and the cut-short tail arms no burst
    /// beside the picture, so no later window is ever discarded.
    /// Automatic PyroWave runs between its floor and the host's pin: a fat
    /// link opens at the pin, a 2.5 GbE wall opens at the ceiling the ramp
    /// licensed and loses no frame, the same wall between two Ethernet ports
    /// opens at the pin unless the pin sits within a tenth of it, a wall that
    /// moves under the pin is cut to and climbed back from, and a link under
    /// the floor holds the floor and tells the player on the fourth judged
    /// window.
    #[test]
    fn automatic_pyrowave_adapts_between_its_floor_and_its_pin() {
        let floor = pyrowave_floor_kbps();
        let bounded = |r: &super::super::Run| {
            r.windows[0]
                .iter()
                .all(|w| (floor..=PYROWAVE_PIN_KBPS).contains(&w.rate_kbps))
        };
        let quiet = |r: &super::super::Run| r.windows[0].iter().all(|w| w.quality_floor.is_none());

        let r = run(&pyrowave_auto_10g());
        assert!(bounded(&r) && quiet(&r));
        assert!(
            r.windows[0]
                .iter()
                .all(|w| w.rate_kbps == PYROWAVE_PIN_KBPS),
            "nothing walls under the pin"
        );

        let r = run(&pyrowave_auto_2g5_wall());
        let (_, s) = r.ramps[0].done.expect("the ramp measured the link");
        assert!(bounded(&r) && quiet(&r));
        assert_eq!(
            r.windows[0].last().expect("the session ran").rate_kbps,
            wall_ceiling_kbps(s.proven_kbps)
        );
        assert!(
            r.windows[0].iter().all(|w| w.dropped == 0),
            "the wall's ceiling holds without a lost frame"
        );

        let r = run(&pyrowave_auto_2g5_wired());
        assert!(bounded(&r) && quiet(&r));
        assert!(
            r.windows[0]
                .iter()
                .all(|w| w.rate_kbps == PYROWAVE_PIN_KBPS && w.dropped == 0),
            "between Ethernet ports a wall the pin fits a tenth under licenses the pin"
        );
        let mut near = pyrowave_auto_2g5_wired();
        near.link.capacity = vec![(0, PYROWAVE_PIN_KBPS / 100 * 110)];
        let r = run(&near);
        let (_, s) = r.ramps[0].done.expect("the ramp measured the link");
        assert_eq!(
            r.windows[0].last().expect("the session ran").rate_kbps,
            wall_ceiling_kbps(s.proven_kbps),
            "a wall within a tenth of the pin licenses 70 %, wired or not"
        );

        let r = run(&pyrowave_auto_wall_moves());
        let at = |t: u64| {
            r.windows[0]
                .iter()
                .rev()
                .find(|w| w.t_ms <= t)
                .expect("a window by then")
                .rate_kbps
        };
        assert!(bounded(&r) && quiet(&r));
        assert_eq!(at(59_000), PYROWAVE_PIN_KBPS);
        assert!(at(70_000) < 1_500_000, "cut under the moved wall");
        assert_eq!(at(179_000), PYROWAVE_PIN_KBPS, "and climbed back");

        let r = run(&pyrowave_auto_floor());
        assert!(
            r.windows[0].iter().all(|w| w.rate_kbps == floor),
            "nothing goes under the floor"
        );
        let judged: Vec<_> = r.windows[0].iter().filter(|w| !w.discarded).collect();
        assert!(
            judged[..3].iter().all(|w| w.quality_floor.is_none()),
            "three windows are not yet a verdict"
        );
        assert!(
            judged[3..].iter().all(|w| w.quality_floor == Some(floor)),
            "the fourth tells the player, and it stays"
        );
    }

    /// A decoder whose latency follows the rate is walked under its budget from three times
    /// over it, and stays there: the small last notches stand no driver down.
    #[test]
    fn a_decoder_with_a_fixed_cost_is_walked_under_its_budget() {
        let r = run(&with_ramp(decoder_slope()));
        let after = |ms: u64| r.windows[0].iter().filter(move |w| w.t_ms >= ms);
        assert!(
            after(45_000).all(|w| w.rate_kbps <= 74_000),
            "over the decoder's budget after 45 s: {:?}",
            after(45_000).map(|w| w.rate_kbps).max()
        );
        assert!(
            after(45_000).all(|w| w.rate_kbps >= 30_000),
            "walked past the budget: {:?}",
            after(45_000).map(|w| w.rate_kbps).min()
        );
    }

    /// A pipeline is neither walked to the floor nor left at the link's rate: it is held
    /// where the rate adds 80-90 % of a period to its latency, 157-176 Mbit/s here.
    #[test]
    fn a_pipeline_is_held_where_the_rate_fills_its_period() {
        let r = run(&with_ramp(decoder_pipeline()));
        let after = |ms: u64| r.windows[0].iter().filter(move |w| w.t_ms >= ms);
        assert!(
            after(30_000).all(|w| w.rate_kbps >= 110_000),
            "walked under its floor: {:?}",
            after(30_000).map(|w| w.rate_kbps).min()
        );
        assert!(
            after(30_000).all(|w| w.rate_kbps <= 180_000),
            "past the retreat band: {:?}",
            after(30_000).map(|w| w.rate_kbps).max()
        );
    }

    /// Its hold gone, the decoder reads 14 ms of a 16.7 ms budget at the rate the session
    /// opens at. On its spare capacity it is held where the rate adds most of a period, as
    /// the one that holds is.
    #[test]
    fn a_decoder_with_spare_capacity_is_held_on_what_the_rate_adds() {
        let r = run(&decoder_declared_spare());
        let late = r.windows[0].iter().filter(|w| w.t_ms >= 60_000);
        let (lo, hi) = late.fold((u32::MAX, 0), |(lo, hi), w| {
            (lo.min(w.rate_kbps), hi.max(w.rate_kbps))
        });
        assert!(lo >= 110_000 && hi <= 210_000, "{lo}..{hi}");
    }

    /// A slow source's gaps cut nothing, and a pipeline first read at the top of the link
    /// is walked down from there once the source runs.
    #[test]
    fn a_pipeline_first_read_at_the_top_is_walked_down() {
        let r = run(&with_ramp(decoder_pipeline_slow_source()));
        let w = &r.windows[0];
        assert!(
            w.iter()
                .filter(|w| w.t_ms < 20_000)
                .all(|w| w.cut_from_kbps.is_none()),
            "a cut on the source's gaps"
        );
        let after = |ms: u64| w.iter().filter(move |w| w.t_ms >= ms);
        assert!(
            after(45_000).all(|w| w.rate_kbps <= 180_000),
            "left past the retreat band: {:?}",
            after(45_000).map(|w| w.rate_kbps).max()
        );
        assert!(
            after(45_000).all(|w| w.rate_kbps >= 100_000),
            "walked under its floor: {:?}",
            after(45_000).map(|w| w.rate_kbps).min()
        );
    }

    #[test]
    fn a_fixed_pyrowave_pin_is_never_lowered() {
        let r = run(&pyrowave_fixed_wall());
        let (at_ms, s) = r.ramps[0].done.expect("the ramp measured the link");
        assert!(s.wall, "the 2.5 GbE wall is the verdict");
        assert!(
            at_ms < BRINGUP_MS,
            "the verdict landed {at_ms} ms into a {BRINGUP_MS} ms bring-up"
        );
        assert!(
            wall_ceiling_kbps(s.proven_kbps) < PYROWAVE_PIN_KBPS,
            "the wall sits under the pin: {} vs {PYROWAVE_PIN_KBPS}",
            s.proven_kbps
        );
        assert!(
            r.asks[0].is_empty(),
            "a wall under a Fixed pin asks for nothing: {:?}",
            r.asks[0]
        );
        assert!(
            r.windows[0]
                .iter()
                .all(|w| w.rate_kbps == PYROWAVE_PIN_KBPS),
            "the pin stands for the whole session"
        );

        let r = run(&pyrowave_pin_holds());
        let (at_ms, s) = r.ramps[0].done.expect("the ramp ran until video");
        assert!(!s.wall, "video ended it — no wall was measured");
        assert!(at_ms >= 200, "it ran until the frames arrived: {at_ms}");
        assert!(s.steps < 8, "cut short: {} steps", s.steps);
        assert!(
            r.asks[0].is_empty(),
            "nothing measured, nothing asked: {:?}",
            r.asks[0]
        );
        assert!(
            r.windows[0]
                .iter()
                .all(|w| w.rate_kbps == PYROWAVE_PIN_KBPS),
            "the pin stands for the whole session"
        );
        // The window the ramp's steps straddled is residue; a burst beside
        // the picture would discard one much later.
        assert!(
            r.windows[0].iter().all(|w| !w.discarded || w.t_ms < 1_500),
            "a cut-short pinned ramp arms no burst beside the picture"
        );
    }

    /// C1: the G5 reaches its measured ceiling in one climb, no cut on the
    /// way, and every step lands where the trace put it.
    #[test]
    fn c1_a_clean_start_climbs_to_the_measured_ceiling() {
        let r = run(&wifi_tv());
        let steps: Vec<u32> = r.steps().into_iter().skip(1).collect();
        assert!(r.cuts().is_empty(), "a clean start must not back off");
        assert!(
            steps.len() >= 8,
            "{} climbs, the trace made 12: {steps:?}",
            steps.len()
        );
        let at_ceiling = r.windows[0]
            .iter()
            .find(|w| w.rate_kbps >= 171_294)
            .expect("the session reaches the ceiling");
        assert!(
            (15_000..=30_000).contains(&at_ceiling.t_ms),
            "reached the ceiling at {} ms",
            at_ceiling.t_ms
        );
        for (i, (&got, &want)) in steps.iter().zip(C1_FIELD.iter()).enumerate() {
            let off = (got as i64 - want as i64) * 100 / want as i64;
            assert!(
                off.abs() <= 15,
                "step {i}: {got} kbps against the trace's {want} ({off} %)"
            );
        }
    }

    /// C2: at the ceiling with nothing else wrong, one unrecoverable frame is
    /// a blip. The rate does not move and the session holds 171 294 kbps for
    /// the rest of its run.
    #[test]
    fn c2_one_lost_frame_after_a_clean_run_is_not_a_cut() {
        let r = run(&wifi_good());
        assert!(
            r.cuts().is_empty(),
            "one lost frame on a clean link must not move the rate: {:?}",
            r.cuts().first().map(|w| (w.t_ms, w.dropped, w.recovery_kf))
        );
        let blip = r.windows[0]
            .iter()
            .find(|w| w.dropped > 0)
            .expect("the frame does die");
        assert!(
            (30_000..=31_500).contains(&blip.t_ms),
            "the injected frame died at {} ms",
            blip.t_ms
        );
        assert!(
            r.windows[0]
                .iter()
                .all(|w| w.rate_kbps == 171_294 || w.discarded),
            "the session holds the ceiling throughout"
        );
    }

    /// C3: a lost frame inside the first ten seconds, on a link with room.
    ///
    /// Nothing else is wrong with the window — the wire carries this rate's
    /// own norm and the delay sits flat — so the rate stands, slow start
    /// stands, and the session reaches its ceiling on the doublings it
    /// already had instead of spending a third of itself and earning them
    /// back.
    #[test]
    fn c3_an_early_lost_frame_on_a_link_with_room_costs_nothing() {
        let r = run(&slow_start_spent());
        let lost = r.windows[0]
            .iter()
            .find(|w| w.dropped > 0)
            .expect("the injected frame dies somewhere");
        assert!(lost.t_ms <= 10_000, "it dies at {} ms", lost.t_ms);
        assert!(r.cuts().is_empty(), "and nothing cuts for it");
        let top = r.windows[0]
            .iter()
            .find(|w| w.rate_kbps >= 170_000)
            .expect("the session reaches its ceiling");
        assert!(top.t_ms <= 20_000, "170 000 took {} ms", top.t_ms);
    }

    /// A cadence refusal costs the ten seconds it lasts, not the session.
    ///
    /// Inside the refusal the controller asks for nothing above what it has;
    /// afterwards it climbs at climb-law steps, not the +12.5 % crawl above a
    /// learned cap, and lands where the same session lands with no refusal.
    #[test]
    fn a_cadence_refusal_holds_climbs_without_learning_a_cap() {
        let sc = host_cadence_refusal();
        let (from_ms, until_ms) = sc.sessions[0].host.cadence_refusal_ms;
        let r = run(&sc);
        let held: Vec<&WindowRec> = r.windows[0]
            .iter()
            .filter(|w| (from_ms..until_ms).contains(&w.t_ms))
            .collect();
        assert!(held.len() > 8, "the refusal covers {} windows", held.len());
        // One ask learns the refusal; the rest of the ten seconds is quiet.
        let asked_up = held
            .iter()
            .filter(|w| w.request_kbps.is_some_and(|k| k > w.rate_kbps))
            .count();
        assert_eq!(asked_up, 1, "kept asking a host that said it was behind");
        // Nothing was learned: the first step after the refusal is the climb
        // law's, which is never a cap lift's eighth.
        let after = r.windows[0]
            .iter()
            .filter(|w| w.t_ms >= until_ms)
            .filter_map(|w| Some((w.rate_kbps, w.request_kbps?)))
            .find(|(at, want)| want > at)
            .expect("it climbs again once the refusal lifts");
        assert!(
            u64::from(after.1) * 100 / u64::from(after.0) > 115,
            "{} → {} kbps is a cap lift, not a climb",
            after.0,
            after.1
        );
        // And it ends where an unrefused session ends.
        let mut clear = host_cadence_refusal();
        clear.sessions[0].host.cadence_refusal_ms = (u64::MAX, u64::MAX);
        let end = |r: &Run| r.windows[0].last().expect("windows").rate_kbps;
        let (refused, never) = (end(&r), end(&run(&clear)));
        assert!(
            u64::from(refused) * 100 / u64::from(never) >= 90,
            "the refusal cost the session: {refused} kbps against {never}"
        );
    }

    /// C6: the startup burst overdrives the link and video dies beside it, so
    /// the keyframe asks that outlive the discarded tail are the burst's own.
    /// They are not judged, and the session climbs on the ceiling it just
    /// measured instead of cutting.
    #[test]
    fn c6_the_startup_burst_no_longer_cuts_the_session_it_measures() {
        let r = run(&wifi_tv_probe_damage());
        let tail = r.windows[0]
            .iter()
            .position(|w| w.discarded)
            .expect("the burst's tail window is discarded");
        assert!(
            r.cuts().is_empty(),
            "the burst's own damage must not move the rate: {:?}",
            r.cuts().first().map(|w| (w.t_ms, w.recovery_kf))
        );
        assert_eq!(
            r.windows[0][tail + 1].recovery_kf,
            0,
            "the asks in the window after the tail belong to the burst"
        );
        let at_ceiling = r.windows[0]
            .iter()
            .find(|w| w.rate_kbps >= 151_200)
            .expect("the session reaches 90 % of the measured ceiling");
        assert!(
            at_ceiling.t_ms <= 25_000,
            "90 % of the ceiling at {} ms",
            at_ceiling.t_ms
        );
    }

    /// The starved decoder's asks go out and are counted apart: nothing cuts, and the
    /// session reaches the rate its ramp measured. Judged as recovery asks, every other
    /// window would be bad and hold the session at the ramp's opening rate.
    #[test]
    fn a_starved_decoder_keeps_its_rate() {
        let sc = with_ramp(starved_decoder());
        let stall = sc.sessions[0]
            .client
            .starved_from_ms
            .expect("the scenario stalls");
        let r = run(&sc);
        let after = || r.windows[0].iter().filter(|w| w.t_ms > stall);
        assert!(
            after().map(|w| w.starved_kf).sum::<u32>() >= 100,
            "the backstop asks"
        );
        assert!(
            after().all(|w| w.recovery_kf == 0),
            "none of them recovery's"
        );
        assert!(r.cuts().is_empty(), "the stall cut the session");
        let end = r.windows[0].last().expect("windows").rate_kbps;
        assert!(end >= sc.achievable_kbps / 10 * 9, "ended at {end} kbps");
    }

    /// A rebuilding decoder's asks go out on an unbroken stream and the recovery driver books
    /// them apart: nothing cuts, and the session keeps the rate its ramp measured. Booked as
    /// recovery asks, the three rebuilds cut it from 172 to 20 Mbit/s.
    #[test]
    fn a_rebuilding_decoder_keeps_its_rate() {
        let sc = with_ramp(decoder_rebuilds());
        let r = run(&sc);
        let windows = &r.windows[0];
        assert!(
            windows.iter().map(|w| w.starved_kf).sum::<u32>() >= 60,
            "the rebuilds ask"
        );
        assert!(
            windows.iter().all(|w| w.recovery_kf == 0),
            "none of them recovery's"
        );
        assert!(r.cuts().is_empty(), "the rebuilds cut the session");
        let end = windows.last().expect("windows").rate_kbps;
        assert!(end >= sc.achievable_kbps / 10 * 9, "ended at {end} kbps");
    }

    /// C7: the quieter half — two or three asks, under the severe bar but at
    /// `RECOVERY_KF_BAD`. Disowned with the rest of the burst's aftermath,
    /// they leave slow start armed and the session doubles to its ceiling.
    #[test]
    fn c7_the_quiet_ask_pair_no_longer_ends_slow_start() {
        let r = run(&wifi_tv_probe_stalled());
        assert!(r.cuts().is_empty(), "nothing in this session backs off");
        let tail = r.windows[0]
            .iter()
            .position(|w| w.discarded)
            .expect("the burst's tail window is discarded");
        assert_eq!(
            r.windows[0][tail + 1].recovery_kf,
            0,
            "the asks in the window after the tail belong to the burst"
        );
        let steps = r.steps();
        assert!(steps.len() >= 8, "{} climbs", steps.len());
        for pair in steps.windows(2).take(8) {
            let pct = u64::from(pair[1]) * 100 / u64::from(pair[0]);
            assert!(
                pct >= 112,
                "{} → {} is {pct} % of the last rate — an additive step, not slow start",
                pair[0],
                pair[1]
            );
        }
        let last = r.windows[0].last().expect("the session ran");
        assert!(
            last.rate_kbps >= 151_200,
            "{} kbps a minute in, against a measured ceiling of 168 000",
            last.rate_kbps
        );
    }

    /// The lowest and the highest rate the encoder ran from `from_ms` on.
    fn encode_band(r: &Run, from_ms: u64) -> (u32, u32) {
        let at = r.encode.rate_at(from_ms);
        let later = r.encode.rates.iter().filter(|r| r.0 > from_ms);
        later.fold((at, at), |(lo, hi), r| (lo.min(r.1), hi.max(r.1)))
    }

    /// The field encoder on content that fills its rate, steadily or one second in three:
    /// the climb passes the knee at 250 Mbit/s and stops under the frame interval. No
    /// frame is late for it, the host steps nothing, and the rate stands from a minute in.
    #[test]
    fn a_tight_encoder_is_climbed_to_its_line_with_no_frame_late() {
        for sc in [encode_knee_175(), encode_bursty()] {
            let name = sc.name;
            let r = run(&with_ramp(sc));
            let e = &r.encode;
            assert!(
                e.late * 200 <= e.frames,
                "{name}: {} of {} late",
                e.late,
                e.frames
            );
            assert!(e.steps.is_empty(), "{name}: stepped {:?}", e.steps);
            let (lo, hi) = encode_band(&r, 60_000);
            assert!(lo >= 250_000 && hi <= lo + lo / 4, "{name}: {lo}..{hi}");
        }
    }

    /// A session that opens past a steep knee has no frame to show what the encoder costs
    /// with nothing to do. It is stepped down to where full frames fit, within seconds,
    /// and stays over the knee at 60 Mbit/s.
    #[test]
    fn a_session_opened_past_its_knee_is_stepped_to_where_frames_fit() {
        let r = run(&with_ramp(encode_steep_knee()));
        let e = &r.encode;
        assert!(!e.steps.is_empty(), "nothing stepped");
        assert!(e.late <= 10 * 120, "{} of {} late", e.late, e.frames);
        let (lo, hi) = encode_band(&r, 30_000);
        assert!(lo >= 60_000 && hi <= lo + lo / 4, "{lo}..{hi}");
    }

    /// A GPU that gets busy at any rate. The host tries a step down, finds it bought
    /// nothing and puts the rate back, 30 s apart at the least. The session keeps the rate
    /// it held, within the notch its client tries for itself.
    #[test]
    fn a_busy_gpu_costs_a_trial_step_and_no_rate() {
        let r = run(&with_ramp(encode_gpu_load_flat()));
        let e = &r.encode;
        let before = e.rate_at(39_000);
        assert!(!e.steps.is_empty(), "no trial");
        for trial in e.steps.chunks(2) {
            let &[(down_ms, down), (back_ms, back)] = trial else {
                panic!("a trial left open: {trial:?}");
            };
            assert!(down < back && back_ms - down_ms < 1_000, "{trial:?}");
        }
        let at: Vec<u64> = e.steps.iter().step_by(2).map(|s| s.0).collect();
        assert!(at.windows(2).all(|t| t[1] - t[0] >= 30_000), "{at:?}");
        let end = e.rate_at(119_000);
        assert!(
            u64::from(end) * 100 >= u64::from(before) * 80,
            "{end} after {before}"
        );
    }

    /// A GPU that gets busy enough to push the held rate past the interval, where a lower
    /// rate fits. The step down stays, and the late frames end with it: three seconds of
    /// them at the most, and a frame in a hundred after.
    #[test]
    fn a_busy_gpu_the_rate_answers_keeps_its_step() {
        let r = run(&with_ramp(encode_gpu_load_rate()));
        let e = &r.encode;
        let before = e.rate_at(39_000);
        assert!(
            e.late <= 3 * 175 + e.frames / 100,
            "{} of {} late",
            e.late,
            e.frames
        );
        let (lo, hi) = encode_band(&r, 45_000);
        assert!(hi < before && lo >= 250_000, "{lo}..{hi} after {before}");
    }

    /// An encoder that misses its interval with nothing to do. No rate helps it, so the
    /// session ends at the rate a host that judges nothing gives it.
    #[test]
    fn an_encoder_slow_at_idle_keeps_its_rate() {
        let sc = with_ramp(encode_slow_at_idle());
        let r = run(&sc);
        let old = run(&legacy(sc, "encode_slow_at_idle"));
        let (end, without) = (r.encode.rate_at(119_000), old.encode.rate_at(119_000));
        assert!(
            u64::from(end) * 10 >= u64::from(without) * 9,
            "{end}, and {without} without"
        );
        assert!(r.encode.steps.len() <= 2, "{:?}", r.encode.steps);
    }

    /// C4's saturated GPU under a host that steps the rate itself: every trial goes back,
    /// and the session ends within a notch of its peak.
    #[test]
    fn a_saturated_gpu_keeps_its_rate_under_a_host_that_steps() {
        let r = run(&gpu_saturated());
        let steps = &r.encode.steps;
        assert!(steps.len() % 2 == 0 && steps.len() <= 6, "{steps:?}");
        let w = &r.windows[0];
        let peak = w.iter().map(|w| w.rate_kbps).max().unwrap_or(0);
        let end = w.last().map_or(0, |w| w.rate_kbps);
        assert!(
            u64::from(end) * 100 >= u64::from(peak) * 80,
            "{end} kbps against a peak of {peak}"
        );
    }

    /// C4: host encode over its budget costs one notch. The encoder does not
    /// answer it, so the rate comes straight back and the down-driver stands
    /// down until a clean run re-probes it 16 windows later.
    #[test]
    fn c4_a_saturated_encoder_costs_one_notch_not_three_cuts() {
        // The trace is of a host that left the rate to the client.
        let r = run(&legacy(gpu_saturated(), "gpu_saturated"));
        let w = &r.windows[0];
        let disarm = w
            .iter()
            .position(|w| w.encode_disarmed)
            .expect("the encode down-driver stands down");
        let cuts_before = w[..=disarm]
            .iter()
            .filter(|w| w.cut_from_kbps.is_some())
            .count();
        assert_eq!(cuts_before, 1, "one notch, and the encoder's answer to it");
        for c in w.iter().filter(|w| w.cut_from_kbps.is_some()) {
            let from = c.cut_from_kbps.unwrap();
            let to = w
                .iter()
                .find(|x| x.t_ms > c.t_ms && x.rate_kbps < from)
                .map(|x| x.rate_kbps)
                .unwrap_or(from);
            assert_eq!(to, from - from / 8, "every step down is one notch");
        }
        // The contention arrives at 12 s; from there the rate never loses
        // more than the notch it gives back.
        let loaded = w.iter().filter(|w| w.t_ms >= 12_000);
        let (peak, floor) = loaded.fold((0, u32::MAX), |(hi, lo), w| {
            (hi.max(w.rate_kbps), lo.min(w.rate_kbps))
        });
        assert!(
            u64::from(floor) * 100 >= u64::from(peak) * 80,
            "{floor} kbps against a peak of {peak}"
        );
        let rearm = w[disarm..]
            .iter()
            .position(|w| !w.encode_disarmed)
            .expect("and it re-arms");
        assert_eq!(
            rearm, 16,
            "16 clean windows after the one that stood it down"
        );
        assert!(
            w[disarm + 1..disarm + rearm]
                .iter()
                .all(|w| w.cut_from_kbps.is_none()),
            "a stood-down driver cuts nothing"
        );
    }

    /// The other half of the same rule: an encoder whose time really is a
    /// function of the rate. Every notch is answered, so it is kept and the
    /// next one may follow — the session walks down to where the encoder
    /// keeps up instead of standing the driver down.
    #[test]
    fn a_weak_encoder_keeps_its_notches_and_walks_down() {
        let r = run(&encoder_weak());
        let w = &r.windows[0];
        assert!(
            w.iter().all(|w| !w.encode_disarmed),
            "an encoder that answers the rate never stands the driver down"
        );
        let cuts = r.cuts();
        assert!(cuts.len() >= 3, "{} notches", cuts.len());
        for c in &cuts {
            let from = c.cut_from_kbps.unwrap();
            let to = w
                .iter()
                .find(|x| x.t_ms > c.t_ms && x.rate_kbps < from)
                .map(|x| x.rate_kbps)
                .unwrap_or(from);
            assert_eq!(to, from - from / 8, "every step down is one notch");
        }
        // 3 550 µs plus 200 µs a megabit past 40 000. The second half of the
        // session averages a little over half of the 164 000 the link offers:
        // the notches took it down there, and the +6 % climb keeps testing
        // the wall between them.
        let tail = &w[w.len() / 2..];
        let mean = tail.iter().map(|w| u64::from(w.rate_kbps)).sum::<u64>() / tail.len() as u64;
        assert!(
            (60_000..110_000).contains(&mean),
            "settled around {mean} kbps"
        );
    }

    /// Ten seeded twelve-minute sessions on Klos54's path.
    fn c5_sessions() -> Vec<(u64, super::super::Run)> {
        (0..10)
            .map(|i| {
                let sc = wan_wg_12(0x5000 + i * 0x11, 720_000);
                (sc.duration_ms, run(&sc))
            })
            .collect()
    }

    /// C5: an open at 1.6 times the tunnel's wall, and a wall the session keeps
    /// walking back into — his 70-session aggregate.
    ///
    /// The first cut and the return trips are the link's. The rate 30 s in is
    /// held to a band — not at the floor, not above what the session
    /// negotiated.
    #[test]
    fn c5_the_tunnel_backs_off_early_and_keeps_re_finding_its_wall() {
        let (mut wall_cuts, mut minutes) = (0u64, 0u64);
        for (i, (duration_ms, r)) in c5_sessions().into_iter().enumerate() {
            let first = r.cuts().first().map(|w| w.t_ms).unwrap_or(u64::MAX);
            assert!(first <= 10_000, "seed {i}: first cut at {first} ms");
            let at30 = r.windows[0]
                .iter()
                .find(|w| w.t_ms >= 30_000)
                .expect("30 s in");
            assert!(
                (3_000..=20_000).contains(&at30.rate_kbps),
                "seed {i}: {} kbps at 30 s",
                at30.rate_kbps
            );
            wall_cuts += r
                .cuts()
                .iter()
                .filter(|w| w.cut_from_kbps.is_some_and(|k| k >= 12_000))
                .count() as u64;
            minutes += duration_ms / 60_000;
        }
        // The return trips are the link's and do not go away; the bound
        // ratchets down as the controller makes them rarer.
        let per_min = wall_cuts * 100 / minutes;
        assert!(
            (10..=35).contains(&per_min),
            "{wall_cuts} cuts from 12 Mbps or above over {minutes} min"
        );
    }

    /// C5's fourth number does not come out of one session on one link.
    ///
    /// The model spends 2–5 % of the time under 5 Mbps against the field's
    /// 22.7 %, and no link parameter inside the given ranges moves it: a
    /// cascade stops as soon as the offer drops under the capacity, which on
    /// a 10–18 Mbps path is three cuts, 20 000 → 6 860. Reaching 3 Mbps takes
    /// either a 5–8 Mbps stretch (#1131: "5–8 on a bad one") or a sibling's
    /// probe burst emptying the path (#1228 — one session floored at 2 Mbps
    /// for four minutes). Neither is in this scenario, and the second needs
    /// the probe the bring-up ramp replaces.
    #[test]
    #[ignore = "needs a worse link or a sibling probe than C5 describes"]
    fn c5_a_fifth_of_the_session_under_5_mbps() {
        let under5: u64 = c5_sessions()
            .iter()
            .map(|(_, r)| u64::from(r.metrics.under5_pct))
            .sum::<u64>()
            / 10;
        println!("under 5 Mbps: {under5} %");
        assert!(
            (10..=35).contains(&under5),
            "{under5} % of the time under 5 Mbps (the field saw 22.7 %)"
        );
    }

    /// The tunnel's delay reading survives its own cascade.
    ///
    /// A cascade can leave a window with no completed AU, exactly where the
    /// queue is deepest. A shard arrives whether or not its frame does, so
    /// every window that received video has a delay reading, ramp or no ramp.
    #[test]
    fn the_tunnel_never_goes_delay_blind_again() {
        for sc in [
            wan_wg_12(0x7A_5500, 180_000),
            with_ramp(wan_wg_12(0x7A_5500, 180_000)),
        ] {
            let audio_kbps = sc.sessions[0].client.audio_kbps;
            let r = run(&sc);
            let blind: Vec<u64> = r.windows[0]
                .iter()
                .filter(|w| !w.discarded && w.actual_kbps > audio_kbps && w.delay.is_none())
                .map(|w| w.t_ms)
                .collect();
            assert!(blind.is_empty(), "{}: blind windows at {blind:?}", sc.name);
            // And the reading is a trend, not a single point: the windows that
            // carry a cascade carry several samples each.
            let thin = r.windows[0]
                .iter()
                .filter(|w| w.delay.is_some_and(|d| d.samples < 2))
                .count();
            assert!(thin <= 1, "{}: {thin} windows with one sample", sc.name);
        }
    }

    /// On Klos54's tunnel the ramp reads low (`wan_ramp_reads_low`), so its
    /// reading held as a ceiling leaves link unused for the session's life.
    ///
    /// As a cap it is asked again on the long clock, and the session walks up
    /// to what the link carries without buying it with frames: parity sized
    /// for the link's own 0.7 % covers the climb as well.
    #[test]
    fn a_measured_wall_is_asked_again_until_the_link_answers() {
        let sc = with_ramp(wan_ramp_reads_low());
        let achievable = sc.achievable_kbps;
        let r = run(&sc);
        let m = r.metrics;
        assert!(
            m.to90_s <= 300,
            "{} s to reach 90 % of what the link carries",
            m.to90_s
        );
        assert!(
            m.lost_per_10min <= 2,
            "{} frames per ten minutes, on a link parity is sized for",
            m.lost_per_10min
        );
        let top = r.windows[0]
            .iter()
            .map(|w| w.rate_kbps)
            .max()
            .expect("windows");
        assert!(
            top > achievable,
            "the session peaked at {top} kbps of a {achievable} kbps link"
        );
        // The cap is still doing its job: nothing runs away past the wall.
        assert!(m.under5_pct == 0 && m.queue_p95_ms < 100, "{m:?}");
    }

    /// A lift the tunnel refuses costs the step it was testing, not a third
    /// of the session.
    ///
    /// The lift is a probe: what it retreats to is the cap it came from, so no
    /// cut on this link lands under the wall the session had already learned.
    #[test]
    fn a_lift_the_tunnel_refuses_costs_the_cap_step() {
        let r = run(&with_ramp(wan_lift_overshoot()));
        for w in r.cuts() {
            let (to, cap) = (
                w.request_kbps.expect("a cut asks for a rate"),
                w.link_cap.expect("the session is riding a learned wall"),
            );
            // A delay this far out is not the lift being refused: the link
            // moved, and the link cut answers that under the cap by design.
            let moved = w.delay.is_some_and(|d| d.rise_us > 50_000);
            assert!(
                to >= cap || moved,
                "{} ms: {} → {to} under a {cap} cap",
                w.t_ms,
                w.cut_from_kbps.unwrap_or_default()
            );
        }
    }

    /// The tunnel's lone lost frame, in the window the row exists for: the
    /// wire carries what the rate asks for, the delay sits on its floor, and
    /// one frame is gone. Anything the controller does with it is judged
    /// against this shape, and most of them cost nothing but the frame.
    #[test]
    fn the_tunnels_burst_costs_one_frame_and_leaves_the_link_alone() {
        let r = run(&with_ramp(wan_lone_loss()));
        let lone: Vec<&WindowRec> = r.windows[0]
            .iter()
            .filter(|w| {
                w.dropped == 1
                    && w.actual_kbps >= w.rate_kbps
                    && w.delay.is_some_and(|d| d.rise_us.abs() < 5_000)
            })
            .collect();
        assert!(
            lone.len() >= 5,
            "the row has to produce the window it is for, got {}",
            lone.len()
        );
        let pairs = r.windows[0].iter().filter(|w| w.dropped > 1).count();

        assert!(
            pairs <= 8,
            "the burst chain lands twice in one window {pairs} times"
        );
        let paid: Vec<u64> = lone
            .iter()
            .filter(|w| w.cut_from_kbps.is_some())
            .map(|w| w.t_ms)
            .collect();
        eprintln!("PAID {} LONE {} PAIRS {pairs}", paid.len(), lone.len());
        assert!(
            paid.len() * 2 <= lone.len(),
            "{} of {} lone frames cost the rate: {paid:?}",
            paid.len(),
            lone.len()
        );
    }

    /// A wall with no queue behind it answers an overshoot with loss.
    ///
    /// The delay never reaches the rise threshold, so nothing but the lost
    /// frames says the rung went too far. The session still has to come back
    /// under the wall and stay there.
    #[test]
    fn a_shallow_wall_answers_the_overshoot_with_loss_and_no_queue() {
        let sc = with_ramp(wan_shallow_wall());
        let r = run(&sc);
        assert!(
            r.metrics.queue_p95_ms < 25 && r.metrics.lost_per_10min > 0,
            "loss without a queue is the whole point: {:?}",
            r.metrics
        );
        let tail = r.windows[0]
            .iter()
            .rev()
            .take(8)
            .map(|w| w.rate_kbps)
            .max()
            .expect("the session runs");
        assert!(tail < 100_000, "the session ends over the wall at {tail}");
    }

    /// Content going still is not the link falling short. A near-still window
    /// carries a fraction of what busy ones taught, and on a lossy link one
    /// repaired shard among its few packets reads as heavy loss: neither may
    /// land the rate on the still picture's wire rate, or mark a wall there.
    #[test]
    fn a_still_picture_on_a_lossy_link_keeps_the_rate() {
        let r = run(&with_ramp(calm_desktop_lossy()));
        let busy = r.windows[0]
            .iter()
            .filter(|w| w.t_ms <= 40_000)
            .map(|w| w.rate_kbps)
            .next_back()
            .expect("the busy phase ran");
        let still: Vec<_> = r.windows[0].iter().filter(|w| w.t_ms > 42_000).collect();
        let low = still.iter().map(|w| w.rate_kbps).min().expect("windows");
        assert!(
            low * 2 >= busy,
            "the still desktop took {busy} kbps down to {low}"
        );
        let cap = still.iter().filter_map(|w| w.link_cap).min();
        assert!(
            cap.is_none_or(|c| c * 2 >= busy),
            "a wall was marked at {cap:?} on a {busy} kbps session"
        );
    }

    /// Content that slows without going still is not the link falling short.
    /// A burst inside a frame-rate dip, or inside a menu that fills a fifth of
    /// each frame, costs the blind ×0.7 step a burst costs anywhere, not a cut
    /// to what the slowed content delivered. Neither marks a wall: the dip is
    /// not short, and the menu's window is starved, which marks nothing.
    #[test]
    fn content_that_slows_is_not_short_of_offered() {
        for (sc, marks) in [(wifi_fps_dip(), false), (wifi_menu_fill(), false)] {
            let r = run(&with_ramp(sc));
            let cut = r.cuts()[0];
            assert!(
                cut.t_ms > 40_000,
                "the burst's cut, not one at {} ms",
                cut.t_ms
            );
            let at = cut.cut_from_kbps.unwrap();
            let next = r.windows[0]
                .iter()
                .find(|w| w.t_ms > cut.t_ms)
                .expect("a window after the cut");
            assert_eq!(
                next.rate_kbps,
                at * 7 / 10,
                "the blind step at {} ms",
                cut.t_ms
            );
            let before = r.windows[0]
                .iter()
                .find(|w| w.t_ms + 750 >= cut.t_ms)
                .unwrap();
            assert_eq!(cut.link_mark_kbps != before.link_mark_kbps, marks);
        }
    }

    /// A cell that gets better: the cap it taught has to get out of the way.
    ///
    /// `lte_variable` steps 8 → 50 Mbps at 75 s. A cell whose 8 Mbps leg
    /// taught a cap gets past it on the re-probe clock: the link carries the
    /// lift, a second unanswered lift drops the cap, and slow start doubles
    /// after the wall that moved instead of crawling +6 % a step. A cell
    /// whose drop window delivered too little to read as a wall learned
    /// none, and the cap it reaches is the one it had before the leg.
    ///
    /// Two lifts take a re-probe clock each, about 48 s, and the 50 Mbps leg
    /// lasts 35 s — so which cells get there is luck, not a property. The
    /// check is that it happens, and that no wall the session followed was
    /// laddered. Do not narrow it back to one cell.
    #[test]
    fn a_wall_that_moved_up_is_found_and_followed() {
        let r = run(&with_ramp(lte_variable()));
        let at = |t: u64| -> &super::super::client::WindowRec {
            r.windows[0]
                .iter()
                .find(|w| w.t_ms >= t)
                .expect("a window there")
        };
        let held = at(70_000);
        assert!(
            held.link_cap.is_some_and(|c| held.rate_kbps <= c),
            "the session should be riding a learned wall at 70 s: {held:?}"
        );
        let mut followed = 0;
        for seed in (0..12).map(|i| 0x7A_5700 + i) {
            let sc = Scenario {
                seed,
                ..lte_variable()
            };
            let r = run(&with_ramp(sc));
            // The cap the session held before the 8 Mbps leg.
            let before = r.windows[0]
                .iter()
                .take_while(|w| w.t_ms < 40_000)
                .last()
                .and_then(|w| w.link_cap);
            let Some(w) = r.windows[0]
                .iter()
                .find(|w| w.t_ms > 75_000 && w.rate_kbps >= 15_000)
            else {
                continue;
            };
            assert!(
                w.link_cap.is_none() || w.link_cap == before,
                "a wall the link stopped answering must be dropped, not laddered: {w:?}"
            );
            followed += 1;
        }
        assert!(
            followed >= 3,
            "the wall that moved up was followed on {followed} of twelve cells"
        );
    }

    /// Two sessions on one path close on each other, a step at a time.
    ///
    /// The nested loop: the host's share sits above each client's own
    /// controller, and either could chase the other.
    /// The newcomer reaches its share on its link cap's ladder — a share is
    /// an allowance, not evidence about its own air — so the two are still
    /// closing when the run ends. What the run shows is the direction: over
    /// the last minute the gap only narrows, and the sibling is not walked
    /// down to meet it. A loop that oscillated would change the gap's sign
    /// and grow it.
    #[test]
    fn two_sessions_on_one_path_close_on_each_other() {
        let r = run(&with_ramp(shared_newcomer()));
        let held: Vec<(u64, Vec<u32>)> = r
            .pairs()
            .into_iter()
            .filter(|(t, rates)| *t >= 90_000 && rates.iter().all(|&k| k > 0))
            .collect();
        assert!(held.len() >= 50, "only {} seconds of overlap", held.len());
        let (first, last) = held.split_at(held.len() / 2);
        let mean = |leg: &[(u64, Vec<u32>)], i: usize| -> u64 {
            leg.iter().map(|(_, r)| u64::from(r[i])).sum::<u64>() / leg.len() as u64
        };
        let (a1, b1) = (mean(first, 0), mean(first, 1));
        let (a2, b2) = (mean(last, 0), mean(last, 1));
        assert!(b2 > b1, "the newcomer stopped climbing at {b1} — {b2}");
        assert!(
            a2.abs_diff(b2) < a1.abs_diff(b1),
            "the gap grew: {a1} against {b1}, then {a2} against {b2}"
        );
        assert!(
            a2 * 10 >= a1 * 8,
            "the sibling was walked down from {a1} to {a2}"
        );
    }

    /// Both sessions ramp at once and each reads its share of the tunnel: the fixed-rate one
    /// is never asked to move, and the Automatic one stops filling the queue in front of it.
    /// The tunnel's own loss may take a lone frame; the queue takes none.
    #[test]
    fn a_fixed_rate_session_keeps_its_rate_and_its_sibling_keeps_the_queue_down() {
        let r = run(&with_ramp(shared_fixed_plus_auto()));
        let fixed: Vec<u32> = r.windows[1].iter().map(|w| w.rate_kbps).collect();
        assert!(
            fixed.iter().all(|&k| k == 8_000),
            "the fixed session was moved: {:?}",
            &fixed[..fixed.len().min(8)]
        );
        assert!(r.asks[1].is_empty(), "{:?}", r.asks[1]);
        assert!(
            r.metrics.queue_p95_ms < 100,
            "queue p95 {} ms",
            r.metrics.queue_p95_ms
        );
        let queued: Vec<_> = r.windows[0]
            .iter()
            .filter(|w| w.dropped > 0 && w.delay.is_none_or(|d| d.mean_us >= 50_000))
            .collect();
        assert!(queued.is_empty(), "frames died behind a queue: {queued:?}");
    }

    /// The ramp finds the 93 Mbit/s hop under a fixed 80 Mbit/s stream before its first
    /// frame, and that wall is the first link rate the host hears after the floor. The rate
    /// is never asked to move.
    #[test]
    fn a_fixed_rate_measures_its_link_before_the_first_frame() {
        let r = run(&with_ramp(fixed_100m()));
        let (at_ms, s) = r.ramps[0].done.expect("the ramp stopped");
        assert!(s.wall && at_ms < BRINGUP_MS, "{s:?} at {at_ms} ms");
        assert!((85_000..=100_000).contains(&s.proven_kbps), "{s:?}");
        assert_eq!(
            r.links[0][..2],
            [(0, crate::abr::LINK_FLOOR_KBPS), (at_ms, s.proven_kbps)]
        );
        assert!(r.asks[0].is_empty(), "{:?}", r.asks[0]);
        assert!(r.windows[0].iter().all(|w| w.rate_kbps == 80_000));
    }

    /// A sibling that goes still lends the path, and a sibling that leaves
    /// hands it over — both a lift step at a time, and neither at the cost of
    /// a cut. The share raises what each may have; the client still earns
    /// every step of it against the wall it measured.
    ///
    /// Both halves of the lend are counted over eight cells, because each turns
    /// on one window. The active session is told about the room only when a
    /// share clock lands on a window whose egress runs two bands over its rate,
    /// which is a session's own noise. Most cells climb; a third of them reach
    /// half again as much. Stillness costs the lender nothing, so when it
    /// moves again it is back near its half of the path within 40 s.
    #[test]
    fn a_still_sibling_lends_the_path_and_a_departing_one_hands_it_over() {
        const HALF_KBPS: u32 = 18_000 / 2;
        let (mut climbed, mut half_again) = (0usize, 0usize);
        let mut lender = Vec::new();
        for seed in (0..8u64).map(|i| 0x7A_5800 + i) {
            let sc = Scenario {
                seed,
                ..shared_idle_lender()
            };
            let r = run(&with_ramp(sc));
            let at = |t: u64, k: usize| {
                r.pairs()
                    .into_iter()
                    .find(|(s, _)| *s == t)
                    .map_or(0, |p| p.1[k])
            };
            let (before, during) = (at(44_000, 0), at(100_000, 0));
            climbed += usize::from(during > before);
            half_again += usize::from(during * 2 >= before * 3);
            lender.push(at(145_000, 1));
        }
        assert!(
            climbed >= 6,
            "the active session took none of the room on {} of eight cells",
            8 - climbed
        );
        assert!(
            half_again >= 3,
            "the active session took half again as much on {half_again} of eight cells"
        );
        let back = lender.iter().filter(|&&k| k * 4 >= HALF_KBPS * 3).count();
        assert!(
            back >= 6,
            "the lender was back at three quarters of its half on {back} of eight \
             cells: {lender:?}"
        );

        let r = run(&with_ramp(shared_leaver()));
        let at = |t: u64| r.pairs().into_iter().find(|(s, _)| *s == t).expect("t").1;
        let (shared, alone) = (at(59_000)[0], at(135_000)[0]);
        assert!(
            alone >= shared * 2,
            "the survivor was still at {alone} kbps against the {shared} it shared"
        );
        assert!(r.metrics.lost_per_10min <= 4, "{:?}", r.metrics);
    }

    /// `SIM_DUMP=c3 cargo test … dump -- --ignored --nocapture`: one
    /// scenario's window trail, for reading a calibration by eye.
    #[test]
    #[ignore = "a reading aid, not a check"]
    fn dump() {
        let sc = match std::env::var("SIM_DUMP").unwrap_or_default().as_str() {
            "c2" => wifi_good(),
            "c3" => slow_start_spent(),
            "c4" => gpu_saturated(),
            "c5" => wan_wg_12(0x5000, 720_000),
            "cutwifi" => ramp_cut_short_wifi(),
            "cutwan" => ramp_cut_short_wan(),
            "cutlan" => lan_1g_cut_short(),
            "wan" => wan_wg_12(0x7A_5500, 180_000),
            "lte" => lte_variable(),
            "brownout" => wan_brownout(),
            "readslow" => wan_ramp_reads_low(),
            "overshoot" => wan_lift_overshoot(),
            "content" => wifi_content_bound(),
            "newcomer" => shared_newcomer(),
            "two" => shared_two_auto(),
            "fixed" => shared_fixed_plus_auto(),
            "lender" => shared_idle_lender(),
            "leaver" => shared_leaver(),
            "c6" => wifi_tv_probe_damage(),
            "knee" => decoder_knee(),
            "overrun" => decoder_overrun(),
            "slope" => decoder_slope(),
            "pipeline" => decoder_pipeline(),
            "slowsource" => decoder_pipeline_slow_source(),
            "spare" => decoder_declared_spare(),
            "starved" => starved_client(),
            "unknown" => unknown_refresh(),
            "idle" => idle_then_motion(),
            "stalled" => wifi_tv_probe_stalled(),
            "rebuild" => host_rebuild_stall(),
            "wave" => host_rebuild_wave(),
            "weak" => encoder_weak(),
            "calm" => calm_desktop_lossy(),
            "lone" => lan_lone_dead_frame(),
            "rebuilds" => decoder_rebuilds(),
            "overtarget" => pyrowave_wire_over_target(),
            "capstall" => cap_stall_window(),
            "fpsdip" => wifi_fps_dip(),
            "menu" => wifi_menu_fill(),
            "noise" => decoder_noise(),
            "warmup" => decoder_warmup(),
            "stamp" => encoder_stall_stamp(),
            "eknee" => encode_knee_175(),
            "esteep" => encode_steep_knee(),
            "eflat" => encode_gpu_load_flat(),
            "erate" => encode_gpu_load_rate(),
            "ebursty" => encode_bursty(),
            "eidle" => encode_slow_at_idle(),
            _ => wifi_tv(),
        };
        // Served the ramp, as most table rows are. `SIM_LEGACY=1` reads the calibration
        // instead.
        let sc = if std::env::var("SIM_LEGACY").is_ok() {
            sc
        } else {
            with_ramp(sc)
        };
        let r = run(&sc);
        for (i, t) in r.ramps.iter().enumerate() {
            println!("session {i} ramp {:?} asks={:?}", t.done, t.asks);
        }
        // Two sessions on one path read as one trajectory or not at all.
        if r.windows.len() > 1 {
            for (t_ms, rates) in r.pairs() {
                println!("t={t_ms:6} {rates:?}");
            }
        }
        for w in &r.windows[0] {
            println!(
                "t={:6} rate={:7} actual={:7} drop={} kf={} cut={:?} disc={} dis={} \
                 cap={:?} mark={} delay={:?}",
                w.t_ms,
                w.rate_kbps,
                w.actual_kbps,
                w.dropped,
                w.recovery_kf,
                w.cut_from_kbps,
                w.discarded,
                w.encode_disarmed,
                w.link_cap,
                w.link_mark_kbps,
                w.delay,
            );
        }
        let e = &r.encode;
        println!(
            "encode frames={} late={} last_late_ms={} held={}",
            e.frames, e.late, e.last_late_ms, e.held
        );
        println!("host steps {:?}", e.steps);
        println!("encoder rates {:?}", e.rates);
        println!("metrics {:?}", r.metrics);
    }

    /// 30 Hz, an encoder that needs 18 ms of its 33 ms interval, and frames around three
    /// quarters of the allowance: the client asks before sixteen full frames have judged
    /// the last climb. Those asks are held, and the session still ends where a host that
    /// judges nothing leaves it.
    #[test]
    fn an_ask_ahead_of_full_frames_costs_no_rate() {
        let host = HostCfg {
            fps: 30,
            encode_us: 18_000,
            encode_jitter_us: 200,
            size_ns_per_mbps: 0,
            content: vec![ContentPhase {
                fill_pct: 74,
                size_jitter_pct: 2,
                ..ContentPhase::default()
            }],
            ..knee_175()
        };
        let sc = with_ramp(encode_bound("encode_30hz", 0x7A_9600, host, 0));
        let r = run(&sc);
        let old = run(&legacy(sc, "encode_30hz"));
        let (end, without) = (r.encode.rate_at(119_000), old.encode.rate_at(119_000));
        assert!(r.encode.held > 0, "no ask was held");
        assert!(end >= without, "{end}, and {without} without");
    }

    /// `cargo test … headroom_readout -- --ignored --nocapture`: every row the headroom
    /// moves against a host without it, both rows, and each encode row's tally.
    #[test]
    #[ignore = "a reading aid, not a check"]
    fn headroom_readout() {
        let mut old = all();
        for sc in &mut old {
            for s in &mut sc.sessions {
                s.host.headroom = false;
            }
        }
        for (new, old) in all().iter().zip(&old) {
            let (n, o) = (run(new), run(old));
            let e = &n.encode;
            if n.metrics != o.metrics {
                println!("MOVED {}", o.metrics.row(new.name));
                println!("   TO {}", n.metrics.row(new.name));
            }
            if n.headroom_acted {
                let last = e.rates.last().map_or(0, |r| r.1);
                println!(
                    "ACTED {} frames={} late={} (without: {}) last_late_ms={} held={} \
                     steps={:?} last={last}",
                    new.name, e.frames, e.late, o.encode.late, e.last_late_ms, e.held, e.steps
                );
            }
        }
    }

    /// `cargo test … repair_readout -- --ignored --nocapture`: waves, lost frames
    /// and kB past the budget per ten minutes, under `Repair::Rfi` and each other
    /// repair, over 16 seeds. One seed is one trajectory, and a repaired frame
    /// moves every draw after it, so a single row reads noise as effect.
    #[test]
    #[ignore = "a reading aid, not a check"]
    fn repair_readout() {
        const SEEDS: u64 = 16;
        println!("scenario\twaves_10min\tlost_10min\tabove_budget_kb_10min");
        for name in [
            "wan_lone_loss",
            "wan_lone_loss_nack",
            "wan_lone_loss_ack",
            "wan_wg_12",
            "wan_wg_12_nack",
            "wan_wg_12_ack",
        ] {
            let (mut waves, mut lost, mut bytes, mut ms) = (0, 0, 0, 0);
            for i in 0..SEEDS {
                let mut sc = all().into_iter().find(|sc| sc.name == name).unwrap();
                sc.seed ^= i.wrapping_mul(0x9E37_79B9);
                let r = run(&sc).repair;
                waves += u64::from(r.waves);
                lost += r.lost;
                bytes += r.above_budget_bytes;
                ms += sc.duration_ms;
            }
            // Tenths, per ten minutes.
            let per = |n: u64| {
                let t = n * 6_000_000 / ms;
                format!("{}.{}", t / 10, t % 10)
            };
            println!(
                "{name}\t{}\t{}\t{}",
                per(waves),
                per(lost),
                per(bytes / 1_000)
            );
        }
    }

    /// Every scenario in the plan's table runs from its fixed seed, and a run
    /// is the same run twice.
    #[test]
    fn every_scenario_runs_and_repeats_itself() {
        for sc in all() {
            let a = run(&sc);
            let b = run(&sc);
            assert_eq!(a.metrics, b.metrics, "{} is not reproducible", sc.name);
            assert!(
                !a.windows[0].is_empty(),
                "{} produced no report window",
                sc.name
            );
            // The headroom holds an ask or steps a rate only where the encoder is the limit.
            let bound = sc.name.starts_with("encode_")
                || ["gpu_saturated", "encoder_stalled"].contains(&sc.name);
            assert!(
                bound || !a.headroom_acted,
                "{}: the headroom acted on an encoder with room",
                sc.name
            );
        }
    }
}
