//! Control task: the handshake stream stays open for mid-stream
//! renegotiation and speed tests. Outbound requests and inbound replies
//! multiplex on one `select!`, so the branches that write `ctrl_send` never
//! hold it at once.

use super::super::*;
use super::*;
use crate::quic::v2::msg::{self as v2msg, V2Message};
use crate::quic::v2::{io as v2io, msg::decode};

pub(super) struct ControlTask {
    pub(super) ctrl_rx: tokio::sync::mpsc::Receiver<CtrlRequest>,
    pub(super) ctrl_send: CtlSend,
    pub(super) ctrl_recv: CtlRecv,
    /// `None` = no connect-time skew handshake (old host); clock re-sync stays off.
    pub(super) clock_rtt_ns: Option<u64>,
    /// The cells this task writes as the host reports them, among them mode, probe, live
    /// bitrate, clock offset, access, host caps, mute, pad slots, launch verdict. Access lands
    /// before `access_tx` fires.
    pub(super) shared: Arc<ClientShared>,
    /// To the data pump: re-syncs, bitrate acks, pipeline gaps and mode switches.
    pub(super) events: PumpTx,
    /// ClipState/ClipOffer share the fetch-data event plane.
    pub(super) clip_event_tx: std::sync::mpsc::SyncSender<ClipEventCore>,
    /// The host's answer to a drag ask joins the events of sends and pulls.
    pub(super) file_event_tx: std::sync::mpsc::Sender<crate::files::FileEvent>,
    /// Host [`CursorShape`] → [`NativeClient::next_cursor_shape`].
    pub(super) cursor_shape_tx: crate::client::planes::ShapeSender,
    /// Access updates → [`NativeClient::next_access_update`]. try_send: a
    /// lagging embedder misses the newest; the two live slots already hold truth.
    pub(super) access_tx: std::sync::mpsc::SyncSender<crate::quic::AccessUpdate>,
    /// [`FEATURE_LIVE_CAPS`](crate::quic::v2::registry::FEATURE_LIVE_CAPS) is in force. Without
    /// it a `SessionCaps` is ignored, because the embedder would not read the change.
    pub(super) follows_caps: bool,
    /// Wakes [`NativeClient::next_caps_update`] after `shared.host_caps` moved.
    pub(super) caps_tx: std::sync::mpsc::SyncSender<()>,
    /// Feature reports for a pad ([`crate::quic::PadFeature`]) → the datagram plane's queue.
    pub(super) hidout_tx: std::sync::mpsc::SyncSender<crate::quic::HidOutput>,
}

impl ControlTask {
    pub(super) async fn run(self) {
        let ControlTask {
            mut ctrl_rx,
            mut ctrl_send,
            mut ctrl_recv,
            clock_rtt_ns,
            shared,
            events,
            clip_event_tx,
            file_event_tx,
            cursor_shape_tx,
            access_tx,
            follows_caps,
            caps_tx,
            hidout_tx,
        } = self;
        let ClientShared {
            mode: mode_slot,
            probe,
            live_bitrate_kbps: live_bitrate,
            clock_offset,
            access_grants,
            access_deadline_unix,
            audio_mute,
            pad_slots,
            launch_outcome,
            start_status,
            anchor,
            ..
        } = &*shared;
        // Mid-stream clock re-sync ([`ClockResync`]): a batch every
        // CLOCK_RESYNC_INTERVAL and when the pump asks (CtrlRequest::ClockResync
        // after its first no-op flush). Echoes land in the read arm; skip if
        // the host never answered the connect-time handshake.
        let mut resync = ClockResync::new();
        let mut resync_guard = clock_rtt_ns.map(ResyncGuard::new);
        // 7 ms: without spacing the 8-round batch finishes inside one ~6 ms
        // video burst and every round samples the same congestion. 7 ms
        // staggers rounds across the ~16.7 ms frame so min-RTT usually
        // lands in a quiet gap.
        const RESYNC_ROUND_SPACING: std::time::Duration = std::time::Duration::from_millis(7);
        let mut staged_round: Option<tokio::time::Instant> = None;
        let mut resync_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + CLOCK_RESYNC_INTERVAL,
            CLOCK_RESYNC_INTERVAL,
        );
        resync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Between applied batches the offset moves at the measured skew. A 1 s tick
        // publishes it: embedders read `clock_offset` directly, never through a getter.
        let mut skew = SkewModel::new(
            clock_offset.load(Ordering::Relaxed),
            std::time::Instant::now(),
        );
        let mut skew_tick = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                req = ctrl_rx.recv() => {
                    let Some(req) = req else { break }; // client dropped
                    let frame = match req {
                        CtrlRequest::Mode(mode, view, display_mm, monitor_mm) => Reconfigure {
                            mode,
                            exclude_codecs: 0,
                            hdr: None,
                            view,
                            display_mm,
                            monitor_mm,
                        }
                        .encode_v2(),
                        CtrlRequest::Codec(exclude) => Reconfigure {
                            mode: *mode_slot.lock().unwrap_or_else(|e| e.into_inner()),
                            exclude_codecs: exclude,
                            hdr: None,
                            view: None,
                            display_mm: crate::quic::DisplaySize::Kept,
                            monitor_mm: crate::quic::DisplaySize::Kept,
                        }
                        .encode_v2(),
                        CtrlRequest::Hdr(hdr) => Reconfigure {
                            mode: *mode_slot.lock().unwrap_or_else(|e| e.into_inner()),
                            hdr: Some(hdr),
                            ..Reconfigure::default()
                        }
                        .encode_v2(),
                        CtrlRequest::Probe(p) => crate::quic::ProbeShaped::from(p).encode_v2(),
                        CtrlRequest::ProbeShaped(p) => p.encode_v2(),
                        CtrlRequest::SetBitrate(bitrate_kbps) => SetBitrate {
                            bitrate_kbps,
                            by_user: None,
                        }
                        .encode_v2(),
                        CtrlRequest::UserBitrate(bitrate_kbps) => SetBitrate {
                            bitrate_kbps,
                            by_user: Some(true),
                        }
                        .encode_v2(),
                        CtrlRequest::ClockResync => {
                            if clock_rtt_ns.is_none() {
                                continue; // no connect-time handshake — host can't answer
                            }
                            staged_round = None; // a new batch abandons any staged round
                            resync.begin(wall_clock_ns()).encode_v2()
                        }
                        CtrlRequest::ClipControl(c) => c.encode_v2(),
                        CtrlRequest::ClipOffer(o) => o.encode_v2(),
                        CtrlRequest::CursorRender(m) => m.encode_v2(),
                        CtrlRequest::InputEdge(ev) => v2msg::encode_input_event(&ev),
                        CtrlRequest::PadIdentity(id) => id.encode_v2(),
                        CtrlRequest::AudioWanted(wanted) => {
                            v2msg::AudioWanted { wanted }.encode_v2()
                        }
                        CtrlRequest::VideoPause(paused) => v2msg::VideoPause { paused }.encode_v2(),
                        CtrlRequest::Screens(screens) => v2msg::Screens { screens }.encode_v2(),
                        CtrlRequest::DragAsk(ask) => ask.encode_v2(),
                        CtrlRequest::DragEnd(end) => end.encode_v2(),
                    };
                    if v2io::write_frame(&mut ctrl_send, &frame).await.is_err() {
                        break;
                    }
                }
                _ = resync_tick.tick(), if clock_rtt_ns.is_some() => {
                    staged_round = None; // a new batch abandons any staged round
                    let probe = resync.begin(wall_clock_ns());
                    if v2io::send(&mut ctrl_send, &probe).await.is_err() {
                        break;
                    }
                }
                _ = skew_tick.tick(), if clock_rtt_ns.is_some() => {
                    let carried = skew.offset_at(std::time::Instant::now());
                    clock_offset.store(carried, Ordering::Relaxed);
                }
                _ = async { tokio::time::sleep_until(staged_round.unwrap()).await },
                        if staged_round.is_some() => {
                    staged_round = None;
                    // Stamp at send so inter-round spacing is not in the RTT.
                    let probe = resync.next_probe(wall_clock_ns());
                    if v2io::send(&mut ctrl_send, &probe).await.is_err() {
                        break;
                    }
                }
                frame = ctrl_recv.read_frame() => {
                    let Ok((ty, body)) = frame else { break }; // stream closed
                    if let Some(ack) = decode::<Reconfigured>(ty, &body)
                        .ok()
                        .filter(|a| a.exclude_codecs != 0)
                    {
                        // A codec answer: a yes arrives as the new epoch's config and frames.
                        if ack.accepted {
                            tracing::info!(excluded = ack.exclude_codecs, "host accepted codec change");
                        } else {
                            tracing::warn!(excluded = ack.exclude_codecs, "host refused codec change");
                            shared.codec_refused.store(ack.exclude_codecs, Ordering::Relaxed);
                        }
                    } else if let Some((ack, hdr)) = decode::<Reconfigured>(ty, &body)
                        .ok()
                        .and_then(|a| Some((a, a.hdr?)))
                    {
                        // An HDR answer: a yes arrives as the new epoch's config and frames.
                        tracing::info!(hdr, accepted = ack.accepted, "host answered HDR ask");
                        let answer = if ack.accepted { 1 } else { 2 };
                        shared.hdr_answer.store(answer, Ordering::Relaxed);
                    } else if let Ok(ack) = decode::<Reconfigured>(ty, &body) {
                        // An anchored host says what it delivers in a `StreamConfig` instead.
                        if ack.accepted && !anchor.lock().unwrap_or_else(|e| e.into_inner()).on {
                            *mode_slot.lock().unwrap_or_else(|e| e.into_inner()) = ack.mode;
                            let _ = events.send(PumpEvent::Mode(ack.mode));
                        }
                        if ack.accepted {
                            tracing::info!(mode = ?ack.mode, "host accepted mode switch");
                        } else {
                            tracing::warn!(active = ?ack.mode, "host rejected mode switch");
                            shared.mode_refusals.fetch_add(1, Ordering::Relaxed);
                        }
                    } else if let Some(cfg) = decode::<v2msg::AudioConfig>(ty, &body)
                        .ok()
                        .filter(|c| c.stream == 0)
                    {
                        tracing::info!(
                            codec = cfg.codec,
                            rate_hz = cfg.rate_hz,
                            first_seq = cfg.first_seq,
                            "the host changes the audio format"
                        );
                        shared.audio_anchor.lock().unwrap_or_else(|e| e.into_inner()).config(&cfg);
                    } else if let Some(cfg) = decode::<v2msg::StreamConfig>(ty, &body)
                        .ok()
                        .filter(|c| c.stream != crate::packet::V2_STREAM_VIDEO)
                    {
                        shared.screens.config(cfg);
                    } else if let Ok(layout) = decode::<v2msg::ScreenLayout>(ty, &body) {
                        tracing::info!(screens = ?layout.screens, "host screen layout");
                        shared.screens.set_layout(layout.screens);
                    } else if let Ok(cfg) = decode::<v2msg::StreamConfig>(ty, &body) {
                        let host = crate::quic::HostLink::of(&cfg);
                        if std::mem::replace(&mut *shared.host_link.lock().unwrap(), host) != host {
                            tracing::info!(
                                kind = host.iface_kind,
                                mbps = host.link_mbps,
                                sndbuf_kb = host.sndbuf_kb,
                                forced_shape = host.forced_shape,
                                "host's link facts"
                            );
                        }
                        let delivered = anchor.lock().unwrap_or_else(|e| e.into_inner()).config(cfg);
                        if let Some(delivery) = delivered {
                            super::anchor::apply(mode_slot, &events, delivery);
                        }
                    } else if let Ok(result) = decode::<ProbeResult>(ty, &body) {
                        let mut p = probe.lock().unwrap();
                        // Freeze delivered figures now. Counters are probe-scoped
                        // (FLAG_PROBE), so video around the burst does not inflate
                        // them. Freeze first→last arrival with them: that interval
                        // is when the bytes arrived, not when the host stopped sending.
                        let base_p = p.base_packets.unwrap_or(p.rx_packets_now);
                        let base_b = p.base_bytes.unwrap_or(p.rx_bytes_now);
                        p.delivered_packets = p.rx_packets_now.saturating_sub(base_p);
                        p.delivered_bytes = p.rx_bytes_now.saturating_sub(base_b);
                        p.client_interval_us = ProbeState::measured_interval_us(
                            p.first_arrival_ns,
                            p.last_arrival_ns,
                            p.delivered_packets,
                        )
                        .unwrap_or(0);
                        p.client_interval_ms = ProbeState::measured_interval_ms(
                            p.first_arrival_ns,
                            p.last_arrival_ns,
                            p.delivered_packets,
                        )
                        .unwrap_or(0);
                        p.host_goodput_bytes = result.bytes_sent;
                        p.host_au = result.packets_sent;
                        p.host_wire_packets = result.wire_packets_sent;
                        p.host_send_dropped = result.send_dropped;
                        p.host_duration_ms = result.duration_ms;
                        p.done = true;
                        p.active = false; // burst over — pump stops mirroring
                        tracing::info!(
                            host_goodput_bytes = result.bytes_sent,
                            wire_packets_sent = result.wire_packets_sent,
                            send_dropped = result.send_dropped,
                            duration_ms = result.duration_ms,
                            delivered_packets = p.delivered_packets,
                            client_interval_ms = p.client_interval_ms,
                            "speed-test probe result"
                        );
                    } else if let Ok(ack) = decode::<BitrateChanged>(ty, &body) {
                        // Host clamp is authoritative. On to the pump's
                        // controller; any ack also means this host renegotiates.
                        tracing::info!(
                            kbps = ack.bitrate_kbps,
                            "host re-targeted encoder bitrate"
                        );
                        // 0 is a nonsense ack (controller ignores it too); don't
                        // wipe the HUD's live target. A host that decides names the rate in
                        // its `RateLine`.
                        if ack.bitrate_kbps > 0 && !shared.host_decides() {
                            live_bitrate.store(ack.bitrate_kbps, Ordering::Relaxed);
                        }
                        let _ = events.send(PumpEvent::BitrateAck(ack.bitrate_kbps, ack.reason));
                    } else if let Some(line) = decode::<crate::quic::RateLine>(ty, &body)
                        .ok()
                        .filter(|_| shared.host_decides())
                    {
                        tracing::debug!(?line, reason = ?line.reason(), "the host's rate line");
                        if line.bitrate_kbps > 0 {
                            live_bitrate.store(line.bitrate_kbps, Ordering::Relaxed);
                        }
                        *shared.rate_line.lock().unwrap() = Some(line);
                    } else if let Ok(load) = decode::<crate::quic::HostLoad>(ty, &body) {
                        // Each report replaces the last: a figure it leaves out is gone.
                        *shared.host_load.lock().unwrap() = load;
                    } else if let Ok(gap) = decode::<crate::quic::PipelineGap>(ty, &body) {
                        // Host rebuilt capture+encoder: the pump discards the in-flight
                        // report window (not congestion).
                        tracing::info!(
                            gap_ms = gap.gap_ms,
                            "host rebuilt its capture/encode pipeline — discarding the report \
                             window in flight"
                        );
                        let _ = events.send(PumpEvent::PipelineGap(gap.gap_ms));
                    } else if let Ok(echo) = decode::<ClockEcho>(ty, &body) {
                        match resync.on_echo(&echo, wall_clock_ns()) {
                            ResyncStep::MoreRounds => {
                                staged_round = Some(
                                    tokio::time::Instant::now() + RESYNC_ROUND_SPACING,
                                );
                            }
                            ResyncStep::Done { offset_ns, rtt_ns } => {
                                let Some(guard) = resync_guard.as_mut() else {
                                    continue; // no connect handshake — batches never start
                                };
                                let (apply, best_of_streak) = match guard.admit(offset_ns, rtt_ns)
                                {
                                    ResyncAdmit::Fresh => (Some((offset_ns, rtt_ns)), false),
                                    ResyncAdmit::BestOfStreak { offset_ns, rtt_ns } => {
                                        (Some((offset_ns, rtt_ns)), true)
                                    }
                                    ResyncAdmit::Rejected { streak } => {
                                        // Repeated rejections are the stale-offset
                                        // starvation signature (RTT above session floor).
                                        tracing::warn!(
                                            rtt_us = rtt_ns / 1000,
                                            floor_us = guard.floor_rtt_ns() / 1000,
                                            streak,
                                            "clock re-sync batch rejected — RTT above the \
                                             session floor (congested window)"
                                        );
                                        let _ = events.send(PumpEvent::ClockResyncRejected);
                                        (None, false)
                                    }
                                };
                                if let Some((offset_ns, rtt_ns)) = apply {
                                    let now = std::time::Instant::now();
                                    // How far the carried offset sat from this batch.
                                    let miss_us =
                                        offset_ns.saturating_sub(skew.offset_at(now)) / 1000;
                                    skew.apply(offset_ns, now);
                                    tracing::info!(
                                        offset_ns,
                                        rtt_us = rtt_ns / 1000,
                                        best_of_streak,
                                        miss_us,
                                        skew_ppm = skew.skew_ppm(),
                                        "mid-stream clock re-sync applied"
                                    );
                                    clock_offset.store(offset_ns, Ordering::Relaxed);
                                    let _ = events.send(PumpEvent::ClockResynced);
                                }
                            }
                            ResyncStep::Idle => {}
                        }
                    } else if let Ok(state) = decode::<ClipState>(ty, &body) {
                        // Host ack/policy for the toggle UI. try_send: lagging
                        // embedder drops newest; a stale toggle heals on the next.
                        let _ = clip_event_tx.try_send(ClipEventCore::State {
                            enabled: state.enabled,
                            policy: state.policy,
                            reason: state.reason,
                        });
                    } else if let Ok(offer) = decode::<ClipOffer>(ty, &body) {
                        // Host copied: surface the lazy format list; fetch only on paste.
                        let _ = clip_event_tx.try_send(ClipEventCore::RemoteOffer {
                            seq: offer.seq,
                            kinds: offer.kinds,
                        });
                    } else if let Ok(files) = decode::<crate::quic::DragFiles>(ty, &body) {
                        let _ = file_event_tx.send(crate::files::FileEvent::Dragged {
                            ask: files.ask,
                            seq: files.seq,
                            count: files.count,
                        });
                    } else if let Ok(chg) = decode::<crate::quic::ShardPayloadChanged>(ty, &body) {
                        // Mid-session shard re-key (design/shard-payload-reneg.md).
                        // Per-frame pinning: nothing to re-key on receive; ack is
                        // telemetry on shrink and the GATE on grow. Silence (no ack)
                        // on out-of-bounds — never grant a grow from garbage.
                        let n = chg.shard_payload as usize;
                        if (crate::config::MIN_SHARD_PAYLOAD..=crate::config::max_shard_payload())
                            .contains(&n)
                            && n % 2 == 0
                        {
                            tracing::info!(
                                shard_payload = n,
                                "host re-keyed the wire shard payload — acking"
                            );
                            let ack = crate::quic::ShardPayloadAck {
                                shard_payload: chg.shard_payload,
                            };
                            if v2io::send(&mut ctrl_send, &ack).await.is_err() {
                                break;
                            }
                        } else {
                            tracing::warn!(
                                shard_payload = n,
                                "out-of-bounds shard-payload change — ignoring (no ack)"
                            );
                        }
                    } else if let Ok(upd) = decode::<crate::quic::AccessUpdate>(ty, &body) {
                        // Console edit or T−5m/T−1m expiry. Fold into live slots
                        // FIRST, then wake the embedder so a reader never sees the
                        // pre-update mask. Host still enforces; this is courtesy.
                        tracing::info!(
                            grants = upd.grants,
                            remaining_secs = upd.remaining_secs,
                            "host updated this session's access"
                        );
                        access_grants.store(upd.grants, Ordering::Relaxed);
                        access_deadline_unix.store(
                            crate::client::access_deadline_from(
                                wall_clock_ns(),
                                upd.remaining_secs,
                            ),
                            Ordering::Relaxed,
                        );
                        let _ = access_tx.try_send(upd);
                    } else if let Ok(caps) = decode::<crate::quic::SessionCaps>(ty, &body) {
                        if !follows_caps {
                            tracing::debug!("ignoring SessionCaps without the feature");
                            continue;
                        }
                        // The values land before the wake, so its reader never sees the old ones.
                        let seq = shared.update_host_caps(&caps);
                        tracing::info!(
                            seq,
                            compositor = caps.compositor.as_str(),
                            host_caps = caps.host_caps,
                            host_caps2 = caps.host_caps2,
                            "host updated what this session may do"
                        );
                        let _ = caps_tx.try_send(());
                    } else if let Ok(st) = decode::<crate::quic::AudioState>(ty, &body) {
                        // The operator muted this session from the console: the host stopped
                        // encoding, so the silence is not a broken link. Own bit — the
                        // player's local mute is theirs, and neither clears the other.
                        tracing::info!(muted = st.muted, "host set this session's audio mute");
                        crate::client::set_mute_bit(
                            audio_mute,
                            crate::client::AUDIO_MUTE_HOST,
                            st.muted,
                        );
                    } else if let Ok(f) = decode::<crate::quic::PadFeature>(ty, &body) {
                        // Same queue as the datagram plane: the embedder's feedback drain
                        // writes it to the physical pad.
                        let _ = hidout_tx.try_send(crate::quic::HidOutput::HidRaw {
                            pad: f.pad,
                            kind: crate::quic::HID_RAW_FEATURE,
                            data: f.data,
                        });
                    } else if let Ok(p) = decode::<crate::quic::PadSlots>(ty, &body) {
                        // Which players this session's pads are. The host decides it —
                        // wire indices are per client, the OS slots are host-wide.
                        tracing::info!(slots = p.slots, "host assigned this session's pad slots");
                        pad_slots.store(p.slots, Ordering::Relaxed);
                    } else if let Ok(o) = decode::<crate::quic::LaunchOutcome>(ty, &body) {
                        tracing::info!(
                            kind = o.kind.as_str(),
                            message = %o.message,
                            "host reported this session's launch"
                        );
                        *launch_outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(o);
                    } else if let Ok(s) = decode::<crate::quic::StartStatus>(ty, &body) {
                        tracing::info!(
                            stage = s.stage.as_str(),
                            percent = s.percent,
                            "host reported what it waits on before the first picture"
                        );
                        *start_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
                    } else if let Ok(shape) = decode::<crate::quic::CursorShape>(ty, &body) {
                        // Pointer bitmap changed. Overflow evicts the oldest: the state
                        // names this one, and the host sends it only once.
                        cursor_shape_tx.send(shape);
                    } else {
                        tracing::debug!(ty, "control frame of a type this client does not read");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::quic::v2::registry::{frames_read_in, Reader, FRAMES, MSG_AUTH_CHALLENGE};

    /// This client reads a frame type exactly when the frame table's reader column names the
    /// client. The sources are every file of it that reads a frame; only a browser reads the auth
    /// challenge.
    #[test]
    fn the_client_reads_what_the_frame_table_says() {
        let sources = [
            include_str!("control_task.rs"),
            include_str!("handshake.rs"),
            include_str!("../pairing.rs"),
            include_str!("../worker.rs"),
            include_str!("../../clipboard.rs"),
            include_str!("../../copied.rs"),
            include_str!("../../files.rs"),
            include_str!("../../quic/clock.rs"),
            include_str!("../../quic/clipstream.rs"),
        ];
        let read: Vec<u64> = sources.iter().flat_map(|s| frames_read_in(s)).collect();
        for &(name, ty, _, reader) in FRAMES {
            let client =
                matches!(reader, Reader::Client | Reader::Both) && ty != MSG_AUTH_CHALLENGE;
            assert_eq!(
                read.contains(&ty),
                client,
                "{name}: the table says {reader:?}"
            );
        }
    }
}
