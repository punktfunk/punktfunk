//! Rate and recovery control between frames: the FEC-driven encoder-rate re-derivation, the
//! client's bitrate requests (in place, or an encoder rebuild), and the keyframe/RFI coalescing
//! with its recovery-cadence diagnosis.

use super::rebuild::Rebuilt;
use super::rebuild_plan::RebuildAsk;
use super::state::{announce_pipeline_gap, StreamState};
use super::*;
use crate::session_plan::settled_within;

impl StreamState {
    /// Apply adaptive FEC behind the encoder rate it implies.
    ///
    /// A move that leaves the encoder rate where it is publishes at once (on
    /// PyroWave most do: its parity is the head's). A synchronous encoder publishes when it
    /// accepts, at the first screen's share in force; an asynchronous one is asked, and the
    /// parity waits in `fec.pending` until the encoder has settled no higher than the rate the
    /// parity leaves room for. A newer proposal or a moved budget asks again. A refusal keeps
    /// the previous FEC and is logged once per proposal.
    pub(super) fn on_fec_moved(&mut self) {
        let requested = self.fec.requested.load(Ordering::Acquire);
        let discarded = self.fec.pending.take();
        if let Some((fec, want)) = discarded {
            if fec == requested && want == self.enc_derive(fec).enc_kbps(self.live.bitrate_kbps) {
                let want_bps = u64::from(want) * 1000;
                let Some(fits) = settled_within(&*self.live.enc, want_bps) else {
                    self.fec.pending = Some((fec, want));
                    return;
                };
                let moved = settle_fec(
                    fits,
                    &self.fec.target,
                    &self.fec.requested,
                    &mut self.fec.last,
                    requested,
                );
                self.note_fec_move(requested, want, moved);
                return;
            }
        }
        if requested == self.fec.last {
            if let Some((_, asked)) = discarded {
                self.ask_back_fec(asked);
            }
            return;
        }
        let prev = self
            .enc_derive(self.fec.last)
            .enc_kbps(self.live.bitrate_kbps);
        let to = self.enc_derive(requested);
        let want = to.enc_kbps(self.live.bitrate_kbps);
        if want == prev {
            publish_fec(&self.fec.target, &mut self.fec.last, requested);
            return;
        }
        match fec_retarget(
            self.live.enc.bitrate_retarget_is_synchronous(),
            |bps| self.live.enc.reconfigure_bitrate(bps),
            u64::from(want) * 1000,
            &self.fec.target,
            &self.fec.requested,
            &mut self.fec.last,
            requested,
        ) {
            FecMove::Published => {
                self.live.applied_share = to.share_permille();
                self.note_fec_move(requested, want, true);
            }
            FecMove::Pending => self.fec.pending = Some((requested, want)),
            FecMove::Held => self.note_fec_move(requested, want, false),
        }
    }

    /// The proposal came back to the applied FEC before the encoder settled the rate `asked`
    /// for another one: ask it back to the applied FEC's rate, or it stays on the other.
    fn ask_back_fec(&mut self, asked: u32) {
        let applied = self.fec.last;
        let back = self.enc_derive(applied).enc_kbps(self.live.bitrate_kbps);
        if asked == back {
            return;
        }
        let moved = fec_retarget(
            self.live.enc.bitrate_retarget_is_synchronous(),
            |bps| self.live.enc.reconfigure_bitrate(bps),
            u64::from(back) * 1000,
            &self.fec.target,
            &self.fec.requested,
            &mut self.fec.last,
            applied,
        );
        if matches!(moved, FecMove::Pending) {
            self.fec.pending = Some((applied, back));
        }
    }

    /// Say what a proposal came to, its percent and whether it spans the whole frame. A hold
    /// the control task re-proposes every window is logged at warn once, then at debug.
    fn note_fec_move(&mut self, requested: u8, encoder_kbps: u32, moved: bool) {
        use crate::native::bitrate::{fec_pct, FEC_WHOLE_FRAME};
        let whole_frame = requested & FEC_WHOLE_FRAME != 0;
        if moved {
            self.fec.hold_logged = 0;
            tracing::debug!(
                fec_pct = fec_pct(requested),
                whole_frame,
                encoder_kbps,
                budget_kbps = self.live.bitrate_kbps,
                "adaptive FEC moved — encoder rate re-derived within the wire budget"
            );
        } else if std::mem::replace(&mut self.fec.hold_logged, requested) != requested {
            tracing::warn!(
                requested_fec_pct = fec_pct(requested),
                whole_frame,
                applied_fec_pct = fec_pct(self.fec.last),
                "adaptive FEC held — encoder did not take the matching bitrate"
            );
        } else {
            tracing::debug!(
                requested_fec_pct = fec_pct(requested),
                "adaptive FEC still held"
            );
        }
    }

    /// The rate to move to: reconfigure in place when the encoder can, else rebuild it at the new
    /// rate ([`RebuildAsk::Bitrate`]), and tell the ceiling what the encoder made of it. It is the
    /// client's latest ask, or what the host's rule decided. A decided rate is tried once an epoch:
    /// an encoder that applied less of it, or whose rebuild failed, would do so every tick.
    ///
    /// A client's ask arrives already resolved against the ceiling: the control task spends it
    /// there, so the ack and the encoder never disagree. Clamping again here would make an ack the
    /// client already holds a promise the encoder was never given.
    ///
    /// The ask waits while a VR session holds a frame of the range its encoder left: a rebuild
    /// would open on that frame.
    pub(super) fn on_bitrate_request(&mut self) {
        self.settle_applied_rate();
        if self.vr.is_some() && self.live.frame.format != self.live.enc_src.0 {
            return;
        }
        let mut want_kbps = None;
        if let Some(decided) = &self.shared.decided {
            let target = decided.target_kbps();
            want_kbps = target.filter(|&k| self.asked != Some((k, self.live.epoch)));
        }
        while let Ok(k) = self.ends.bitrate_rx.try_recv() {
            want_kbps = Some(k);
        }
        self.live
            .enc
            .set_send_spread_us(self.shared.send_spread_us.load(Ordering::Relaxed));
        let Some(new_kbps) = want_kbps.filter(|&k| k != self.live.bitrate_kbps) else {
            return;
        };
        if !self.retarget_in_place(new_kbps) {
            let from_kbps = self.live.bitrate_kbps;
            match self.rebuild(RebuildAsk::Bitrate(new_kbps)) {
                Ok(Rebuilt::Built) => tracing::info!(
                    from_kbps,
                    to_kbps = self.live.bitrate_kbps,
                    requested_kbps = new_kbps,
                    "encoder rebuilt at new bitrate (adaptive bitrate)"
                ),
                Ok(Rebuilt::Kept(e)) | Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), to_kbps = new_kbps,
                        "bitrate-change encoder rebuild failed — keeping the current rate")
                }
                Ok(Rebuilt::Unchanged) => {}
            }
        }
        self.asked = Some((new_kbps, self.live.epoch));
        // The ask was acked before it got here, and this loop's own step since may have been
        // acked after it: the client is told the rate again, now that the encoder runs it.
        if std::mem::take(&mut self.stepped) {
            let _ = self
                .ends
                .retarget_tx
                .send((self.live.bitrate_kbps, AckReason::EncoderLimit));
        }
    }

    /// `new_kbps` on the live encoder at the first screen's share in force, no IDR. `false` = it
    /// cannot take a rate in place.
    fn retarget_in_place(&mut self, new_kbps: u32) -> bool {
        let ed = self.enc_now();
        if !self
            .live
            .enc
            .reconfigure_bitrate(ed.enc_kbps(new_kbps) as u64 * 1000)
        {
            return false;
        }
        self.live.applied_share = ed.share_permille();
        let applied_kbps = self.applied_kbps(new_kbps);
        tracing::info!(
            from_kbps = self.live.bitrate_kbps,
            to_kbps = applied_kbps,
            requested_kbps = new_kbps,
            "encoder bitrate reconfigured in place (adaptive bitrate — no IDR)"
        );
        self.note_applied_rate(new_kbps, applied_kbps);
        if applied_kbps < self.live.bitrate_kbps {
            self.pipelining.behind_score = 0;
        }
        self.facts.counters.note_bitrate(applied_kbps);
        self.live.bitrate_kbps = applied_kbps;
        self.shared
            .live_bitrate
            .store(applied_kbps, Ordering::Relaxed);
        true
    }

    /// The headroom's own step ([`punktfunk_core::abr::headroom`]): `to_kbps` on the live
    /// encoder in place, down where full frames miss the frame interval and back where that
    /// bought no encode time. The way back stops at the path share and at what the client
    /// asked for since the step down ([`restore_bound`]). The client is told, as it is of any
    /// rate it did not ask for. An encoder that takes no rate in place is stepped no more.
    pub(super) fn step_rate(&mut self, to_kbps: u32, why: &punktfunk_core::abr::headroom::Outcome) {
        let from_kbps = self.live.bitrate_kbps;
        let ask = &self.shared.client_ask_kbps;
        let to_kbps = if to_kbps > from_kbps {
            let share_kbps = self.facts.counters.share.share_kbps();
            restore_bound(to_kbps, from_kbps, share_kbps, ask.load(Ordering::Relaxed))
        } else {
            ask.store(0, Ordering::Relaxed);
            to_kbps
        };
        if to_kbps == from_kbps {
            return;
        }
        if !self.retarget_in_place(to_kbps) {
            self.headroom.no_cuts();
            return;
        }
        self.note_headroom_rate(true);
        self.stepped = true;
        let _ = self
            .ends
            .retarget_tx
            .send((self.live.bitrate_kbps, AckReason::EncoderLimit));
        tracing::info!(
            from_kbps,
            to_kbps = self.live.bitrate_kbps,
            full_us_p50 = why.full_us.map(|f| f.0),
            full_us_p90 = why.full_us.map(|f| f.1),
            floor_us = why.floor_us,
            idle_us = why.idle_us,
            interval_us = self.live.geometry.interval().as_micros() as u64,
            restored = why.zone == punktfunk_core::abr::headroom::Zone::Restored,
            "the host stepped the rate itself — full frames missed the frame interval, or a \
             step down bought no encode time and went back"
        );
    }

    /// What the live encoder applied of `asked`, as a wire budget; `asked` when it does not say.
    fn applied_kbps(&self, asked: u32) -> u32 {
        let ed = self.enc_now();
        self.live
            .enc
            .applied_bitrate_bps()
            .map(|b| (b / 1000) as u32)
            .filter(|&k| k > 0)
            .map(|k| ed.applied_budget_kbps(asked, k))
            .unwrap_or(asked)
    }

    /// A rate rebuild committed: the session runs what its new encoder applied of `asked`, and
    /// the escalation evidence, which was the old encoder's, starts over.
    pub(super) fn adopt_rebuilt_rate(&mut self, asked: u32) {
        let applied = self.applied_kbps(asked);
        self.note_applied_rate(asked, applied);
        self.facts.counters.note_bitrate(applied);
        self.live.bitrate_kbps = applied;
        self.shared.live_bitrate.store(applied, Ordering::Relaxed);
        self.pipelining.behind_score = 0;
        self.pipelining.depth_frames = 0;
        self.pipelining.clean_since = None;
    }

    /// A rate rebuild failed: a refused climb still teaches the ceiling, though it cost no
    /// encoder. Down there is no ceiling to learn; the client was acked a rate the session is
    /// not running and is told the one it is.
    pub(super) fn keep_rate(&mut self, asked: u32) {
        if asked > self.live.bitrate_kbps {
            self.note_applied_rate(asked, self.live.bitrate_kbps);
        } else {
            let _ = self
                .ends
                .retarget_tx
                .send((self.live.bitrate_kbps, AckReason::EncoderLimit));
        }
    }

    /// The rate the encoder settled on, read back after the fact.
    ///
    /// An encoder that applies a retarget on its own thread — the Windows IDD
    /// driver, whose bitrate control is a queued message with no reply —
    /// answers a frame later, so the read taken beside the request cannot see a
    /// decline. Only a retarget is read back this way, and only a rate below
    /// the session's own is acted on: an encoder that answers in place cannot
    /// trip it, because the session rate came from this same read-back.
    fn settle_applied_rate(&mut self) {
        // A pending FEC ask is the encoder's answer to parity, not to the
        // budget: read against the applied FEC it would look like a clamp.
        if !self.live.retargeted || self.fec.pending.is_some() {
            return;
        }
        let ed = self.enc_now();
        let Some(applied) = self
            .live
            .enc
            .applied_bitrate_bps()
            .map(|b| (b / 1000) as u32)
            .filter(|&k| k > 0)
            .map(|k| ed.applied_budget_kbps(self.live.bitrate_kbps, k))
            .filter(|&k| k < self.live.bitrate_kbps)
        else {
            return;
        };
        tracing::info!(
            from_kbps = self.live.bitrate_kbps,
            to_kbps = applied,
            "the encoder settled below the rate it was given — the session follows it"
        );
        self.note_applied_rate(self.live.bitrate_kbps, applied);
        self.facts.counters.note_bitrate(applied);
        self.live.bitrate_kbps = applied;
        self.shared.live_bitrate.store(applied, Ordering::Relaxed);
    }

    /// What the encoder made of `want`: the ceiling learns it, and a client that
    /// was promised `want` is corrected.
    ///
    /// A failed rebuild reports the rate it kept, so a refusal that costs no
    /// encoder at all still teaches the ceiling.
    fn note_applied_rate(&mut self, want: u32, applied: u32) {
        self.live.retargeted = true;
        self.shared
            .encoder_ceiling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_applied(want, applied);
        if applied < want {
            let _ = self
                .ends
                .retarget_tx
                .send((applied, AckReason::EncoderLimit));
        }
    }

    /// Publish capture health, then serve the host's own repairs (a recovered source stall at
    /// once, a torn reference or a `/status` force-IDR once the base cooldown allows), then fold
    /// the client's asks (keyframe requests, RFI ranges) into at most one encoder action: an
    /// RFI when the encoder can anchor, else one IDR per cooldown. A client keyframe ask that
    /// lands in the same tick as an RFI the encoder anchored is the same loss: the anchor
    /// repairs it, and a re-ask past the anchor's flight forces the IDR.
    pub(super) fn on_recovery_requests(&mut self) {
        let mut want_kf = false;
        // Staged recovery closed on real source frames: the client held the last image
        // through the hole, so the next AU is an IDR, owed in-flight records are invalid, and
        // the measured local outage is announced so the straddling window is not scored as
        // congestion.
        if self.health_published_at.elapsed() >= std::time::Duration::from_millis(500) {
            self.health_published_at = std::time::Instant::now();
            *self
                .shared
                .capture_health
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                self.live.capturer.supervised().map(|s| s.health());
            // A client that roamed shares a path with whoever is at its new address now.
            crate::session_status::refresh_peer(
                self.live_session.id,
                self.facts.conn.remote_address().ip(),
            );
        }
        self.live.asks.drain(&mut *self.live.capturer);
        if let Some(outage) = self.live.asks.outage.take() {
            let outage_ms = outage.as_millis().min(u32::MAX as u128) as u32;
            tracing::info!(
                outage_ms,
                "capture recovered from a source stall — forcing an IDR, announcing the gap"
            );
            // The host's own repair, not a client ask: straight to the encoder, then stamped so
            // the cooldown swallows the client's echo of the same freeze. Through the gate, the
            // stamp would coalesce this IDR itself.
            self.live.enc.request_keyframe();
            self.facts.counters.link.note_idr();
            self.clock.inflight.clear();
            self.clock.last_forced_idr = Some(std::time::Instant::now());
            announce_pipeline_gap(&self.ends.gap_tx, outage_ms);
        }
        if std::mem::take(&mut self.live.asks.idr) {
            tracing::info!(
                "capture re-held a re-sent buffer — owing an IDR over the reference it may \
                 have torn"
            );
            self.owed_idr = true;
        }
        if self.shared.force_idr.swap(false, Ordering::Relaxed) {
            self.owed_idr = true;
        }
        self.serve_owed_idr();
        self.serve_owed_client_idr();
        // Kept apart from the host's own reasons: a client ask never pre-empts the RFI.
        let mut client_kf = false;
        let mut failed_anchor: Option<u32> = None;
        while let Ok(named) = self.ends.keyframe.try_recv() {
            client_kf = true;
            failed_anchor = named.or(failed_anchor);
        }
        let mut rfi_range: Option<(u32, u32)> = None;
        while let Ok((first, last)) = self.ends.rfi.try_recv() {
            rfi_range = Some(match rfi_range {
                Some((pf, pl)) => (pf.min(first), pl.max(last)),
                None => (first, last),
            });
        }
        if self.plan.codec == crate::encode::Codec::PyroWave
            && (want_kf || client_kf || rfi_range.is_some())
        {
            tracing::debug!(
                want_kf,
                client_kf,
                ?rfi_range,
                "PyroWave session: recovery request ignored (all-intra — next frame is the recovery)"
            );
            want_kf = false;
            client_kf = false;
            rfi_range = None;
        }
        // An RFI the encoder declined is proof that recovery needs an IDR — the anchor
        // itself was lost, or every surviving reference is tainted. Not an echo.
        let mut rfi_declined = false;
        let mut anchored = false;
        if !want_kf {
            if let Some((first, last)) = rfi_range {
                let width = last.wrapping_sub(first);
                if width > punktfunk_core::packet::RFI_MAX_RANGE {
                    tracing::debug!(first, last, width, "RFI range too wide — keyframe instead");
                    want_kf = true;
                } else if self.live.enc.caps().supports_rfi
                    && self
                        .live
                        .enc
                        .invalidate_ref_frames(first as i64, last as i64)
                {
                    self.last_rfi = Some(std::time::Instant::now());
                    self.rfi_answer_idx = Some(self.clock.next_submit());
                    anchored = true;
                } else {
                    want_kf = true;
                    rfi_declined = true;
                    self.facts.counters.link.note_rfi_declined();
                }
            }
        }
        if client_kf && anchored {
            tracing::debug!("keyframe request coalesced — rides on the RFI just anchored");
        } else if want_kf || client_kf {
            self.force_keyframe(Ask::naming(
                rfi_declined,
                rfi_range.map(|(first, _)| first),
                failed_anchor,
                self.clock.last_key_idx,
                self.rfi_answer_idx,
            ));
        }
    }

    /// The IDR cooldown before any unhealed IDR doubles it.
    fn cooldown_base(&self) -> std::time::Duration {
        if self.live.enc.caps().intra_refresh_recovery {
            IDR_COOLDOWN_INTRA
        } else {
            IDR_COOLDOWN_FULL
        }
    }

    /// A client ask the keyframe gate held back goes out when the cooldown ends, so the
    /// client does not wait for its own 500 ms re-ask. A frame the client confirmed since
    /// says it has its picture back, and nothing goes.
    fn serve_owed_client_idr(&mut self) {
        if !self.kf_gate.owes() {
            self.kf_owed_idx = None;
            return;
        }
        let healed = confirmed(self.shared.acked.load(Ordering::Relaxed))
            .zip(self.kf_owed_idx)
            .is_some_and(|(a, since)| (a.last as u32).wrapping_sub(since) < u32::MAX / 2);
        let base = self.cooldown_base();
        let now = std::time::Instant::now();
        let Some((cooldown, unhealed)) =
            self.kf_gate
                .serve_owed(now, base, self.clock.last_forced_idr, healed)
        else {
            return;
        };
        tracing::debug!(
            unhealed,
            cooldown_ms = cooldown.as_millis() as u64,
            "forcing the keyframe a cooldown held back"
        );
        self.live.enc.request_keyframe();
        self.facts.counters.link.note_idr();
        self.clock.last_forced_idr = Some(now);
    }

    /// The host's own repair IDR. It is not an echo of anything the client saw, so the echo
    /// gate neither swallows it nor counts it: it waits out the base cooldown after the last
    /// IDR (that one was encoded before the tear, or is the torn frame), then goes straight to
    /// the encoder and starts the cooldown for the client's echo. PyroWave is all intra.
    fn serve_owed_idr(&mut self) {
        if !self.owed_idr {
            return;
        }
        if self.plan.codec == crate::encode::Codec::PyroWave {
            self.owed_idr = false;
            return;
        }
        let base = self.cooldown_base();
        let now = std::time::Instant::now();
        if self
            .clock
            .last_forced_idr
            .is_some_and(|t| now.saturating_duration_since(t) < base)
        {
            return;
        }
        self.owed_idr = false;
        tracing::info!("forcing the host's repair IDR");
        self.live.enc.request_keyframe();
        self.facts.counters.link.note_idr();
        self.clock.last_forced_idr = Some(now);
    }

    /// One forced IDR per cooldown. A stream whose recovery marks the client can lift on heals
    /// over ~0.5 s (2 s window); every other stream's only repair is the IDR, so the window is
    /// short — swallow the round-trip echo, re-issue a lost IDR promptly. The gate times both
    /// from the link's round trip and when the last keyframe left. An IDR the client re-asks
    /// after is one it lost or could not use; each such IDR doubles the cooldown
    /// ([`idr_cooldown`]), and a run of them is the gate's storm ([`IDR_STORM`]).
    fn force_keyframe(&mut self, ask: Ask) {
        let base = self.cooldown_base();
        let now = std::time::Instant::now();
        let keyframe_left = *self
            .shared
            .keyframe_left
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.kf_gate.measure(
            self.facts.conn.rtt(),
            self.live.geometry.interval(),
            keyframe_left,
        );
        match self
            .kf_gate
            .decide(now, base, self.clock.last_forced_idr, self.last_rfi, ask)
        {
            KeyframeVerdict::Coalesced { cooldown, unhealed } => {
                // In-flight IDR has not repaired the client yet — do not RFI-anchor over that damage.
                self.live.enc.distrust_references();
                if self.kf_gate.owes() {
                    self.kf_owed_idx.get_or_insert(self.clock.next_submit());
                }
                tracing::debug!(
                    cooldown_ms = cooldown.as_millis() as u64,
                    unhealed,
                    "keyframe request coalesced — within the IDR cooldown; RFI anchor trust \
                     withdrawn until the IDR repairs the client"
                );
            }
            KeyframeVerdict::RfiEcho { swallowed } => {
                // Do not distrust: the recovery frame is still in flight.
                tracing::debug!(
                    swallowed,
                    "keyframe request coalesced — echo of an RFI-recovered loss"
                );
            }
            KeyframeVerdict::Force {
                cooldown,
                unhealed,
                rfi_unhealed,
            } => {
                tracing::debug!(
                    rfi_unhealed,
                    unhealed,
                    cooldown_ms = cooldown.as_millis() as u64,
                    "forcing keyframe (client decode recovery)"
                );
                if rfi_unhealed {
                    self.live.enc.distrust_references();
                }
                self.live.enc.request_keyframe();
                self.facts.counters.link.note_idr();
                self.clock.last_forced_idr = Some(now);
                // A re-issue is the host's own cooldown, not a disturbance with a period.
                if unhealed == 0 {
                    if let Some(period) = self.recovery_cadence.note(now) {
                        self.diagnose_recovery_cadence(period);
                    }
                }
            }
        }
    }

    /// Forced keyframes have become periodic: say which side is at fault, from the client's
    /// delivery count and the wire re-key history — never a guess at the display.
    fn diagnose_recovery_cadence(&self, period: std::time::Duration) {
        let client_rx = self.shared.client_packets_received.load(Ordering::Relaxed);
        let sent = self.sent;
        if client_rx == 0 {
            tracing::error!(
                period_s = format!("{:.1}", period.as_secs_f64()),
                frames_sent = sent,
                "video isn't reaching the client — it reports 0 packets received all \
                 session while control works, so the picture is black. A hop drops \
                 full-size datagrams (see the 'wire MTU' lines) or the video DSCP mark \
                 (PUNKTFUNK_DSCP=0 tests that), or the client can't open them: it counts \
                 packets after decrypt"
            );
        } else if let Some(ppm) = self
            .facts
            .counters
            .share
            .wire_loss_ppm()
            .filter(|&p| p >= 900_000)
        {
            tracing::warn!(
                period_s = format!("{:.1}", period.as_secs_f64()),
                wire_loss_ppm = ppm,
                "client keyframe recoveries while the path stopped carrying video — the \
                 client's last report counted under a tenth of the packets sent, after video \
                 had arrived. A new path or a hop that drops full-size datagrams does this; \
                 the 'wire MTU' lines say whether the client moved"
            );
        } else if matches_client_recovery_cooldown(period) {
            if client_rx == u32::MAX {
                tracing::warn!(
                    period_s = format!("{:.1}", period.as_secs_f64()),
                    frames_sent = sent,
                    "client keyframe recoveries land on a client cooldown, but this \
                     client reports no packet count, so the host can't tell a client that \
                     can't keep up from one that receives nothing. The client log decides: \
                     'receive backlog stopped draining' is the first, 'no video received … \
                     into the session' the second"
                );
            } else {
                tracing::warn!(
                    period_s = format!("{:.1}", period.as_secs_f64()),
                    client_packets_received = client_rx,
                    "client keyframe recoveries match the client's jump-to-live cooldown \
                     while video arrives — the client can't keep up and sheds its receive \
                     queue, not a host display fault. A slower decode path or a link below \
                     the bitrate does this; its log shows 'receive backlog stopped \
                     draining' and any decode rung that demoted"
                );
            }
        } else if self.shared.wire_rekeys.load(Ordering::Relaxed) > 0 {
            tracing::warn!(
                period_s = format!("{:.1}", period.as_secs_f64()),
                wire_rekeys = self.shared.wire_rekeys.load(Ordering::Relaxed),
                "client keyframe recoveries are METRONOMIC on a session whose wire \
                 MTU had to be re-keyed mid-stream — a constrained path (VPN/overlay \
                 adapter, lowered NIC MTU) black-holing full-size video is the prime \
                 suspect, NOT a host/display disturbance; see the 'wire MTU' lines \
                 above, and pin PUNKTFUNK_WIRE_MTU to skip the lossy discovery window \
                 on this path"
            );
        } else if cfg!(windows) {
            tracing::warn!(
                period_s = format!("{:.1}", period.as_secs_f64()),
                "client keyframe recoveries are METRONOMIC — a periodic host/display \
                 disturbance (display-topology churn, display-poller software, \
                 virtual-display timing) is the likely cause, not random network \
                 loss; correlate with 'slow display-descriptor poll' / 'display \
                 descriptor changed' / 'IDD-push capture stall' lines"
            );
        } else {
            tracing::warn!(
                period_s = format!("{:.1}", period.as_secs_f64()),
                "client keyframe recoveries are METRONOMIC — a timer, not random loss. \
                 'audio egress' with late=0 in the same window clears this process; then \
                 read the 'wire egress' line for that window (outq_max_kb, tx_dropped, \
                 carrier_changes = this box's kernel or NIC) and any 'network changed' \
                 line at the same instant (DHCP renewal, route or link flap). Both clean \
                 = the path or the client: the client's per-second stats decide"
            );
        }
    }
}

/// Where a step back up to `to_kbps` stops: at the path share and at the client's ask since
/// the step down, `0` being none of either. Both may have come while the step answered them,
/// and then they reached no encoder. Never under the live rate: a step back does not cut.
fn restore_bound(to_kbps: u32, live_kbps: u32, share_kbps: u32, ask_kbps: u32) -> u32 {
    let most = |kbps: u32| if kbps == 0 { u32::MAX } else { kbps };
    to_kbps
        .min(most(share_kbps))
        .min(most(ask_kbps))
        .max(live_kbps)
}

/// Publish one FEC target to the packetizer and the stream's applied record.
fn publish_fec(fec_target: &AtomicU8, last_fec: &mut u8, requested: u8) {
    *last_fec = requested;
    fec_target.store(requested, Ordering::Release);
}

/// What a FEC proposal came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FecMove {
    /// Parity moved with the encoder.
    Published,
    /// An asynchronous encoder queued the rate; parity waits for it to settle.
    Pending,
    /// The encoder refused the rate; parity stays where it was.
    Held,
}

/// Apply a control-proposed FEC target behind the encoder's answer. A
/// synchronous accepted retarget moves applied FEC at once and an asynchronous
/// one waits for [`settle_fec`]. A refusal returns the slot to the applied
/// value unless a newer proposal landed.
pub(super) fn fec_retarget(
    synchronous: bool,
    retarget: impl FnOnce(u64) -> bool,
    bps: u64,
    fec_target: &AtomicU8,
    fec_requested: &AtomicU8,
    last_fec: &mut u8,
    requested: u8,
) -> FecMove {
    if !retarget(bps) {
        hold_fec(fec_requested, *last_fec, requested);
        return FecMove::Held;
    }
    if synchronous {
        publish_fec(fec_target, last_fec, requested);
        FecMove::Published
    } else {
        FecMove::Pending
    }
}

/// An asynchronous retarget the encoder has settled. Parity follows only when the encoder
/// `fits` the rate the new parity leaves room for ([`settled_within`]).
pub(super) fn settle_fec(
    fits: bool,
    fec_target: &AtomicU8,
    fec_requested: &AtomicU8,
    last_fec: &mut u8,
    requested: u8,
) -> bool {
    if fits {
        publish_fec(fec_target, last_fec, requested);
        true
    } else {
        hold_fec(fec_requested, *last_fec, requested);
        false
    }
}

/// Return the proposal slot to the applied value, unless the control task has
/// written a newer proposal since.
fn hold_fec(fec_requested: &AtomicU8, applied: u8, requested: u8) {
    let _ = fec_requested.compare_exchange(requested, applied, Ordering::AcqRel, Ordering::Acquire);
}

/// A recovery frame's flight on a link with no round-trip sample: encode, wire, decode. A
/// request inside it echoes the loss the frame repairs; one past it says the frame landed and
/// did not.
const RECOVERY_FLIGHT: std::time::Duration = std::time::Duration::from_millis(300);

/// Frame periods an anchor spends off the wire: up to two waiting for the encoder (the Windows
/// driver acts on the frame after next), one to encode and send, one to decode. An anchor is a
/// P-frame, which the pacer spreads over at most two periods and mostly far less.
const ANCHOR_FRAMES: u32 = 4;

/// Frame periods after an IDR's last packet left before a request can answer it: the client's
/// decode and one of slack. The IDR's own send is timed, never estimated: on a slow link a
/// large one takes many periods.
const IDR_LEFT_FRAMES: u32 = 2;

/// Longest wait between forced IDRs, whatever the backoff. 3 s of a broken picture is the
/// ceiling a user tolerates over a storm of repairs that never take.
const IDR_COOLDOWN_MAX: std::time::Duration = std::time::Duration::from_secs(3);

/// Base cooldown where the encoder's recovery marks let the picture heal over ~0.5 s.
pub(super) const IDR_COOLDOWN_INTRA: std::time::Duration = std::time::Duration::from_secs(2);

/// Base cooldown where the IDR is the only repair, so the wait is short. `synth_abr` takes
/// this one: an arithmetic encoder has no recovery marks.
pub(super) const IDR_COOLDOWN_FULL: std::time::Duration = std::time::Duration::from_millis(750);

/// Consecutive unhealed IDRs that name the state in the log and refute an unmeasured link.
const IDR_STORM: u32 = 3;

/// A request this long after the previous one opens a new episode: the run of unhealed IDRs,
/// the swallowed RFI echoes and the previous request all belong to the old one.
const KF_EPISODE_RESET: std::time::Duration = std::time::Duration::from_secs(1);

/// Requests the RFI echo hedge swallows inside the anchor's flight before the next one forces
/// an IDR.
const RFI_ECHO_MAX_SWALLOWED: u32 = 2;

/// `base` doubled per unhealed IDR, capped at [`IDR_COOLDOWN_MAX`].
fn idr_cooldown(base: std::time::Duration, unhealed: u32) -> std::time::Duration {
    base.saturating_mul(1u32 << unhealed.min(2))
        .min(IDR_COOLDOWN_MAX)
}

/// What one keyframe request gets ([`KeyframeGate::decide`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum KeyframeVerdict {
    /// Inside the IDR cooldown: nothing sent, RFI anchor trust withdrawn.
    Coalesced {
        cooldown: std::time::Duration,
        unhealed: u32,
    },
    /// Echo of a loss an in-flight RFI repairs: nothing sent.
    RfiEcho { swallowed: u32 },
    /// Send the IDR. `unhealed` = consecutive IDRs the client re-asked after, this one
    /// included; `rfi_unhealed` = an RFI echo was swallowed and the client still asks.
    Force {
        cooldown: std::time::Duration,
        unhealed: u32,
        rfi_unhealed: bool,
    },
}

/// How long the encoder stays on confirmed references past the last window that showed loss.
const LOSS_MODE_HOLD: std::time::Duration = std::time::Duration::from_secs(10);

/// While the link loses packets the encoder references only frames the client confirmed
/// ([`crate::encode::Encoder::set_reference_floor`]), so a lost frame is skipped, not
/// repaired. On with a lossy report window, off [`LOSS_MODE_HOLD`] past the last. Each
/// switch is logged, with the mean reference distance on the way off.
#[derive(Default)]
pub(super) struct LossMode {
    /// `PUNKTFUNK_ACKED_REFS`: `Some` holds the mode all session, `None` follows the link.
    forced: Option<bool>,
    seen: Option<std::time::Instant>,
    on: bool,
    frames: u64,
    distance: u64,
}

impl LossMode {
    pub(super) fn new(forced: Option<bool>) -> LossMode {
        LossMode {
            forced,
            ..LossMode::default()
        }
    }

    pub(super) fn is_on(&self) -> bool {
        self.on
    }

    /// The confirmed frames frame `wire` may reference, given whether a lossy window arrived
    /// since the last frame and what the client confirmed (`last << 16 | mask`). A forced
    /// mode ignores the link.
    pub(super) fn floor(
        &mut self,
        lossy: bool,
        acked: u64,
        wire: u32,
        now: std::time::Instant,
    ) -> Option<crate::encode::Acked> {
        if lossy {
            self.seen = Some(now);
        }
        let on = self.forced.unwrap_or_else(|| {
            self.seen
                .is_some_and(|t| now.duration_since(t) < LOSS_MODE_HOLD)
        });
        if on != self.on {
            self.on = on;
            if on {
                tracing::info!("acked references engaged: the link shows loss");
            } else {
                // Hundredths: a mean of 1 costs no quality, one of 2 up to a decibel.
                let mean = self.distance as f64 / self.frames.max(1) as f64;
                tracing::info!(
                    frames = self.frames,
                    mean_distance = %format_args!("{mean:.2}"),
                    "acked references released"
                );
                (self.frames, self.distance) = (0, 0);
            }
        }
        let floor = confirmed(acked).filter(|_| on)?;
        self.frames += 1;
        self.distance += u64::from(wire.wrapping_sub(floor.last as u32));
        Some(floor)
    }
}

/// The client's confirmations as an encoder takes them: `last << 16 | mask`, `None` until the
/// first ([`crate::native::wiring::NONE_ACKED`]).
pub(super) fn confirmed(acked: u64) -> Option<crate::encode::Acked> {
    (acked != crate::native::wiring::NONE_ACKED).then(|| crate::encode::Acked {
        last: i64::from((acked >> 16) as u32),
        mask: acked as u16,
    })
}

/// Frames whose plaintext a NACK can still reach.
pub(super) const RESEND_FRAMES: usize = 3;
/// Bytes the ring holds at most; the oldest frames go first, never the one in progress.
const RESEND_BYTES: usize = 4 << 20;

/// The plaintext of the last few frames' packets, as the session staged them
/// ([`punktfunk_core::session::Session::tap_plaintext`]), for a client that names the shards
/// one of them lacks. The ring keeps the tap's own buffers and hands the tap those of the frame
/// it overwrites, so a packet is never copied twice. At most three frames' buffers exist.
#[derive(Default)]
pub(super) struct ResendRing {
    frames: std::collections::VecDeque<RingFrame>,
    /// Frames shed over [`RESEND_BYTES`], empty, their buffers kept for [`Self::begin`].
    shed: Vec<RingFrame>,
    bytes: usize,
}

#[derive(Default)]
struct RingFrame {
    index: u32,
    sent: Option<std::time::Instant>,
    wires: Vec<Vec<u8>>,
    used: usize,
}

impl RingFrame {
    fn bytes(&self) -> usize {
        self.wires[..self.used].iter().map(Vec::len).sum()
    }
}

/// A plaintext packet's place in its block, from its `punktfunk/2` header.
#[derive(Clone, Copy)]
struct Place {
    base: u32,
    shard: u16,
    k: u16,
    m: u16,
}

/// Where a plaintext packet of video frame `index` sits; `None` for any other packet.
fn place(p: &[u8], index: u32) -> Option<Place> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(p.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(p.get(o..o + 4)?.try_into().ok()?));
    let video = *p.first()? == punktfunk_core::packet::V2_STREAM_VIDEO;
    (video && u32_at(8)? == index).then_some(())?;
    Some(Place {
        base: u32_at(18)?,
        shard: u16_at(22)?,
        k: u16_at(24)?,
        m: u16_at(26)?,
    })
}

impl ResendRing {
    /// Frame `index` starts in the oldest frame's buffers, or a shed frame's; its packets
    /// follow through [`Self::note`].
    pub(super) fn begin(&mut self, index: u32) {
        let mut f = if self.frames.len() >= RESEND_FRAMES {
            self.frames.pop_front()
        } else {
            self.shed.pop()
        }
        .unwrap_or_default();
        self.bytes -= f.bytes();
        (f.index, f.sent, f.used) = (index, Some(std::time::Instant::now()), 0);
        self.frames.push_back(f);
    }

    /// One packet the current frame staged: the ring keeps `plaintext`'s buffer and leaves
    /// one it no longer needs in its place.
    pub(super) fn note(&mut self, plaintext: &mut Vec<u8>) {
        while self.bytes > RESEND_BYTES && self.frames.len() > 1 {
            let mut old = self.frames.pop_front().expect("more than one");
            self.bytes -= old.bytes();
            old.used = 0;
            self.shed.push(old);
        }
        let Some(f) = self.frames.back_mut() else {
            return;
        };
        if f.used == f.wires.len() {
            f.wires.push(Vec::new());
        }
        let slot = &mut f.wires[f.used];
        std::mem::swap(slot, plaintext);
        f.used += 1;
        self.bytes += slot.len();
    }

    /// Frame `index`'s packets the client named, and how long ago the frame went out;
    /// `None` when the ring no longer holds it. A name is a data shard's index in the AU,
    /// or a parity shard's numbered after all the data in block order, as the client's
    /// reassembler counts them.
    pub(super) fn pick(&self, index: u32, shards: &[u16]) -> Option<(Vec<&[u8]>, u64)> {
        let f = self.frames.iter().find(|f| f.index == index)?;
        let video: Vec<(&[u8], Place)> = f.wires[..f.used]
            .iter()
            .filter_map(|w| Some((w.as_slice(), place(w, index)?)))
            .collect();
        let total_data = video.iter().map(|(_, p)| p.base + u32::from(p.k)).max()?;
        let mut blocks: Vec<(u32, u16)> = video.iter().map(|(_, p)| (p.base, p.m)).collect();
        blocks.sort_unstable();
        blocks.dedup();
        let parity_at = |base: u32| {
            total_data
                + blocks
                    .iter()
                    .take_while(|(b, _)| *b < base)
                    .map(|(_, m)| u32::from(*m))
                    .sum::<u32>()
        };
        let name = |p: &Place| {
            if p.shard < p.k {
                p.base + u32::from(p.shard)
            } else {
                parity_at(p.base) + u32::from(p.shard - p.k)
            }
        };
        let picked = video
            .iter()
            .filter(|(_, p)| shards.contains(&(name(p) as u16)))
            .map(|(w, _)| *w)
            .collect();
        let age = f.sent.map_or(0, |t| t.elapsed().as_millis() as u64);
        Some((picked, age))
    }
}

/// Episode state behind [`StreamState::force_keyframe`]: which requests coalesce, and how far
/// the IDR cooldown has backed off. A request past the last IDR's flight means that IDR landed
/// and did not heal; each such IDR doubles the cooldown ([`idr_cooldown`]); a cooldown no such
/// request lands in resets the run, as does a [`KF_EPISODE_RESET`] gap.
#[derive(Default)]
pub(super) struct KeyframeGate {
    last_request: Option<std::time::Instant>,
    rfi_echo_swallowed: u32,
    unhealed: u32,
    refuted: Arc<crate::send_pacing::Refutation>,
    /// The link's smoothed round trip and the stream's frame period ([`Self::measure`]);
    /// `None` until a round-trip sample.
    link: Option<(std::time::Duration, std::time::Duration)>,
    /// When the latest keyframe's last packet left the host.
    keyframe_left: Option<std::time::Instant>,
    /// A request the cooldown held back that the last IDR cannot answer: it goes when the
    /// cooldown ends ([`Self::serve_owed`]). `true`: every such request proved a loss after
    /// that IDR, so serving it is no sign the IDR failed.
    owed: Option<bool>,
}

/// What one keyframe request proves beyond its arrival ([`KeyframeGate::decide`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Ask {
    /// The encoder declined an RFI: recovery needs an IDR, and this is no echo.
    pub(super) rfi_declined: bool,
    /// Every frame it names is after the last keyframe: a loss that keyframe cannot have
    /// repaired, and no sign the keyframe failed.
    pub(super) after_idr: bool,
    /// It names a frame from the last anchor on: the anchor arrived and did not repair.
    pub(super) anchor_failed: bool,
}

impl Ask {
    /// The ask of a request that names frames: `lost_first` opens a range no RFI anchored,
    /// `failed_anchor` is an anchor the client could not use. `last_key` is the last
    /// keyframe's wire index, `answer` the first frame coded after the last anchored RFI.
    /// A range that reaches back to the keyframe says the keyframe itself was lost.
    pub(super) fn naming(
        rfi_declined: bool,
        lost_first: Option<u32>,
        failed_anchor: Option<u32>,
        last_key: Option<u32>,
        answer: Option<u32>,
    ) -> Ask {
        let from = |frame: u32, mark: Option<u32>| {
            mark.is_some_and(|m| frame.wrapping_sub(m) < u32::MAX / 2)
        };
        let after_key = last_key.map(|k| k.wrapping_add(1));
        Ask {
            rfi_declined,
            after_idr: lost_first
                .or(failed_anchor)
                .is_some_and(|f| from(f, after_key)),
            anchor_failed: failed_anchor.is_some_and(|f| from(f, answer)),
        }
    }
}

impl From<bool> for Ask {
    /// A request that proves nothing but whether an RFI was declined.
    fn from(rfi_declined: bool) -> Self {
        Ask {
            rfi_declined,
            ..Ask::default()
        }
    }
}

impl KeyframeGate {
    /// A gate whose [`IDR_STORM`] raises `refuted` ([`crate::send_pacing::Refutation`]).
    pub(super) fn new(refuted: Arc<crate::send_pacing::Refutation>) -> Self {
        KeyframeGate {
            refuted,
            ..KeyframeGate::default()
        }
    }

    /// The link's smoothed round trip, the stream's frame period and when the latest keyframe's
    /// last packet left. A zero round trip is no sample.
    pub(super) fn measure(
        &mut self,
        rtt: std::time::Duration,
        frame: std::time::Duration,
        keyframe_left: Option<std::time::Instant>,
    ) {
        self.link = (!rtt.is_zero()).then_some((rtt, frame));
        self.keyframe_left = keyframe_left;
    }

    /// A request at `at` comes after the IDR forced at `idr` could reach the client: one round
    /// trip and [`IDR_LEFT_FRAMES`] past its last packet, or [`RECOVERY_FLIGHT`] past the
    /// force with no round-trip sample. An IDR not yet sent is still in flight.
    fn past_idr_flight(&self, idr: std::time::Instant, at: std::time::Instant) -> bool {
        match self.link {
            Some((rtt, frame)) => self
                .keyframe_left
                .filter(|&left| left >= idr)
                .is_some_and(|left| at >= left + rtt + frame * IDR_LEFT_FRAMES),
            None => at.saturating_duration_since(idr) >= RECOVERY_FLIGHT,
        }
    }

    /// An anchor's flight: one round trip and [`ANCHOR_FRAMES`], or [`RECOVERY_FLIGHT`] with no
    /// round-trip sample.
    fn anchor_flight(&self) -> std::time::Duration {
        self.link
            .map_or(RECOVERY_FLIGHT, |(rtt, frame)| rtt + frame * ANCHOR_FRAMES)
    }

    /// What one keyframe request at `now` gets. Inside the IDR cooldown it coalesces, except
    /// the episode's first client request past that IDR's flight: the IDR landed and did not
    /// heal, so it forces now and the cooldown doubles. A coalesced request the IDR cannot
    /// answer is owed at the cooldown's end ([`Self::serve_owed`]): one that names a loss
    /// after the IDR, or one past its flight. Inside an anchored RFI's flight a request is
    /// its echo, swallowed twice, unless it says the anchor failed. A loss after the last
    /// IDR never counts that IDR as unhealed. The [`IDR_STORM`]th unhealed IDR in a row is
    /// logged and refutes an unmeasured link.
    pub(super) fn decide(
        &mut self,
        now: std::time::Instant,
        base: std::time::Duration,
        last_idr: Option<std::time::Instant>,
        last_rfi: Option<std::time::Instant>,
        ask: impl Into<Ask>,
    ) -> KeyframeVerdict {
        let ask = ask.into();
        let rfi_declined = ask.rfi_declined;
        let new_episode = self
            .last_request
            .is_none_or(|t| now.duration_since(t) > KF_EPISODE_RESET);
        if new_episode {
            self.rfi_echo_swallowed = 0;
            self.unhealed = 0;
        }
        let prev_request = self.last_request.replace(now).filter(|_| !new_episode);
        let cooldown = idr_cooldown(base, self.unhealed);
        let since_idr = |t: Option<std::time::Instant>| t.map(|t| now.saturating_duration_since(t));
        let in_cooldown = since_idr(last_idr).is_some_and(|d| d < cooldown);
        let past_flight = last_idr.is_some_and(|idr| self.past_idr_flight(idr, now));
        let missed_now =
            in_cooldown && !rfi_declined && !ask.after_idr && self.unhealed == 0 && past_flight;
        if in_cooldown && !missed_now {
            if ask.after_idr || (!rfi_declined && past_flight) {
                self.owed = Some(self.owed.unwrap_or(true) && ask.after_idr);
            }
            return KeyframeVerdict::Coalesced {
                cooldown,
                unhealed: self.unhealed,
            };
        }
        if !rfi_declined
            && !ask.anchor_failed
            && since_idr(last_rfi).is_some_and(|d| d < self.anchor_flight())
            && self.rfi_echo_swallowed < RFI_ECHO_MAX_SWALLOWED
        {
            self.rfi_echo_swallowed += 1;
            return KeyframeVerdict::RfiEcho {
                swallowed: self.rfi_echo_swallowed,
            };
        }
        let missed = !ask.after_idr
            && (missed_now
                || last_idr
                    .zip(prev_request)
                    .is_some_and(|(idr, req)| self.past_idr_flight(idr, req)));
        self.owed = None;
        let rfi_unhealed = std::mem::take(&mut self.rfi_echo_swallowed) > 0;
        let cooldown = self.count_forced(missed, base);
        KeyframeVerdict::Force {
            cooldown,
            unhealed: self.unhealed,
            rfi_unhealed,
        }
    }

    /// A request the cooldown held back is owed ([`Self::serve_owed`]).
    pub(super) fn owes(&self) -> bool {
        self.owed.is_some()
    }

    /// The owed request's IDR once the cooldown since `last_idr` has run out: the new
    /// cooldown and the unhealed count, to force now. `healed`: the client confirmed a frame
    /// since, so nothing is owed any more.
    pub(super) fn serve_owed(
        &mut self,
        now: std::time::Instant,
        base: std::time::Duration,
        last_idr: Option<std::time::Instant>,
        healed: bool,
    ) -> Option<(std::time::Duration, u32)> {
        let new_loss = self.owed?;
        if healed {
            self.owed = None;
            return None;
        }
        let cooldown = idr_cooldown(base, self.unhealed);
        if last_idr.is_some_and(|t| now.saturating_duration_since(t) < cooldown) {
            return None;
        }
        self.owed = None;
        self.rfi_echo_swallowed = 0;
        Some((self.count_forced(!new_loss, base), self.unhealed))
    }

    /// Count one forced IDR: `missed` says the IDR before it did not heal. The new cooldown.
    fn count_forced(&mut self, missed: bool, base: std::time::Duration) -> std::time::Duration {
        self.unhealed = if missed { self.unhealed + 1 } else { 0 };
        let cooldown = idr_cooldown(base, self.unhealed);
        if self.unhealed == IDR_STORM {
            self.refuted.raise(crate::send_pacing::Evidence::IdrStorm);
            tracing::warn!(
                unhealed = self.unhealed,
                cooldown_ms = cooldown.as_millis() as u64,
                "forced IDRs are not healing the client — it loses the repair itself (decoder, \
                 receive buffer or link), not a host display disturbance. IDR cooldown backed \
                 off; the client log's 'receive backlog stopped draining' decides which"
            );
        }
        cooldown
    }
}

/// ±10 % of [`punktfunk_core::reanchor::FLUSH_COOLDOWN`]: a software cooldown is the most
/// periodic thing in the system.
fn matches_client_flush_cadence(period: std::time::Duration) -> bool {
    let flush = punktfunk_core::reanchor::FLUSH_COOLDOWN;
    period.abs_diff(flush) < flush / 10
}

/// ±10 % of [`punktfunk_core::reanchor::NO_VIDEO_RETRY`]. Opposite fault from flush cadence;
/// only the delivery count tells which.
fn matches_client_no_video_cadence(period: std::time::Duration) -> bool {
    let no_video = punktfunk_core::reanchor::NO_VIDEO_RETRY;
    period.abs_diff(no_video) < no_video / 10
}

fn matches_client_recovery_cooldown(period: std::time::Duration) -> bool {
    matches_client_flush_cadence(period) || matches_client_no_video_cadence(period)
}

#[cfg(test)]
mod tests {
    use super::super::swap::tests::CountsKeyframes;

    /// An asynchronous encoder that records the rates it is asked for.
    struct Retargets(std::sync::Arc<std::sync::Mutex<Vec<u64>>>);

    impl crate::encode::Encoder for Retargets {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
            self.0.lock().unwrap().push(bps);
            true
        }
        fn bitrate_retarget_is_synchronous(&self) -> bool {
            false
        }
    }

    /// A rate taken in place is derived at the first screen's share in force, so the screens'
    /// next turn owes the encoder no second retarget.
    #[test]
    fn an_in_place_rate_takes_the_first_screens_share() {
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        f.st.ends.bitrate_rx = rx;
        f.st.shared
            .screen_wire
            .primary_share
            .store(500, Ordering::Relaxed);
        tx.send(f.st.live.bitrate_kbps / 2)
            .expect("the loop's end is open");
        f.st.on_bitrate_request();
        f.st.on_screens();
        assert_eq!(asked.lock().unwrap().len(), 1, "retargeted twice");
    }

    /// A rate ask that comes while a VR session holds a frame its encoder can't take is applied
    /// once it holds one the encoder takes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_rate_ask_waits_for_a_frame_the_vr_encoder_takes() {
        let dir = tempfile::tempdir().expect("a socket dir");
        let mut f = super::super::swap::tests::fake();
        f.st.vr = Some(super::super::vr::vr_session(dir.path()));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        f.st.ends.bitrate_rx = rx;
        tx.send(f.st.live.bitrate_kbps / 2)
            .expect("the loop's end is open");
        f.st.live.frame.format = pf_frame::PixelFormat::X2Bgr10;
        f.st.on_bitrate_request();
        assert!(asked.lock().unwrap().is_empty(), "applied too early");
        f.st.live.frame.format = f.st.live.enc_src.0;
        f.st.on_bitrate_request();
        assert_eq!(asked.lock().unwrap().len(), 1, "the ask was lost");
    }

    /// The loop takes the rate the host's rule decided once, and again on another encoder. The
    /// client is told nothing: the rule's own line names the rate.
    #[test]
    fn a_decided_rate_is_asked_once_an_epoch() {
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let decided = std::sync::Arc::new(crate::native::abr::Decided::default());
        f.st.shared.decided = Some(decided.clone());
        let opening = f.st.live.bitrate_kbps;
        let asks = |st: &mut super::StreamState| {
            st.on_bitrate_request();
            asked.lock().unwrap().len()
        };
        assert_eq!(asks(&mut f.st), 0, "nothing decided yet");
        decided.set(opening / 2, 40_000);
        assert_eq!((asks(&mut f.st), asks(&mut f.st)), (1, 1));
        assert_eq!(f.st.live.bitrate_kbps, opening / 2);
        // The encoder settles lower, and is not asked the same again.
        f.st.live.bitrate_kbps = opening / 3;
        assert_eq!(asks(&mut f.st), 1);
        f.st.live.epoch += 1;
        assert_eq!(asks(&mut f.st), 2);
        assert_eq!(f.st.live.bitrate_kbps, opening / 2);
    }

    /// A climb whose full frames miss the frame interval is stepped back in place, and the
    /// client is told. A step that buys no encode time goes back, and the client is told
    /// again. A client's ask applied after a step is acked once more: the two may have crossed.
    #[test]
    fn a_climb_past_the_interval_is_stepped_back_and_the_client_told() {
        use punktfunk_core::abr::headroom::EncodeHeadroom;
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        f.st.ends.bitrate_rx = rx;
        let (retarget_tx, mut retarget_rx) = tokio::sync::mpsc::unbounded_channel();
        f.st.ends.retarget_tx = retarget_tx;
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        let interval = f.st.live.geometry.interval();
        let opened = std::time::Instant::now() - std::time::Duration::from_secs(3);
        f.st.headroom = EncodeHeadroom::new(interval, true, opened);
        let opening = f.st.live.bitrate_kbps;
        // `n` ticks, each after one frame the encoder took `share` of the interval over.
        let ticks = |st: &mut super::StreamState, n: u32, full: bool, share: f32| {
            for _ in 0..n {
                let now = std::time::Instant::now();
                st.next = now + interval;
                let us = interval.mul_f32(share).as_micros() as u32;
                let bytes = if full { u32::MAX } else { 0 };
                st.headroom.note_au(bytes, us, false, now);
                st.adapt_to_cadence(now);
            }
        };
        // Light frames at 60 % of the interval give the floor. Then the client climbs, and
        // full frames at the new rate miss the interval.
        ticks(&mut f.st, 130, false, 0.6);
        assert_eq!(f.st.live.bitrate_kbps, opening, "light frames stepped it");
        tx.send(opening + opening / 2)
            .expect("the loop's end is open");
        f.st.on_bitrate_request();
        let held = f.st.live.bitrate_kbps;
        assert!(held > opening && retarget_rx.try_recv().is_err());
        // The climb reaches the headroom a tick after the encoder took it: 16 frames and one.
        ticks(&mut f.st, 17, true, 1.1);
        let stepped = f.st.live.bitrate_kbps;
        assert!(stepped < held, "full frames past the interval kept {held}");
        let told = retarget_rx.try_recv().ok();
        assert_eq!(told, Some((stepped, AckReason::EncoderLimit)));
        let limit = |st: &super::StreamState| st.shared.encode_limit_kbps.load(Ordering::Relaxed);
        assert_eq!(limit(&f.st), stepped);
        // The step bought nothing: a quarter second later the rate goes back, and no climb
        // is granted there. The reason is the busy GPU, not an encoder limit.
        std::thread::sleep(std::time::Duration::from_millis(260));
        ticks(&mut f.st, 16, true, 1.1);
        assert_eq!(f.st.live.bitrate_kbps, held, "a step that bought nothing");
        let told = retarget_rx.try_recv().ok();
        assert_eq!(told, Some((held, AckReason::EncoderLimit)));
        ticks(&mut f.st, 64, true, 1.1);
        assert_eq!(f.st.live.bitrate_kbps, held, "stepped again inside the bar");
        let unproven = f.st.shared.encode_unproven.load(Ordering::Relaxed);
        assert_eq!((limit(&f.st), unproven), (held, true));
        // A client ask after the host's own step is acked again once the encoder runs it.
        tx.send(held / 2).expect("the loop's end is open");
        f.st.on_bitrate_request();
        let told = retarget_rx.try_recv().ok();
        assert_eq!(told, Some((held / 2, AckReason::EncoderLimit)));
        assert_eq!(asked.lock().unwrap().len(), 4);
    }

    /// The loop steps the rate of an Automatic session alone, never PyroWave's, and only on
    /// an encoder that takes a rate at once.
    #[test]
    fn only_an_automatic_rate_taken_at_once_is_stepped() {
        use crate::encode::Codec;
        let mut f = super::super::swap::tests::fake();
        let slow = Retargets(Default::default());
        for (kbps, codec, at_once, steps) in [
            (0, Codec::H265, true, true),
            (20_000, Codec::H265, true, false),
            (0, Codec::PyroWave, true, false),
            (0, Codec::H265, false, false),
        ] {
            let terms = std::sync::Arc::get_mut(&mut f.st.facts.terms)
                .expect("the fake holds the only terms");
            (terms.hello.bitrate_kbps, terms.codec) = (kbps, codec);
            let enc: &dyn crate::encode::Encoder = if at_once { &*f.st.live.enc } else { &slow };
            assert_eq!(
                super::super::state::steps_rate(&f.st.facts.terms, enc),
                steps,
                "{kbps} kbit/s, {codec:?}, at once {at_once}"
            );
        }
    }

    /// A step that bought nothing goes back no further than the path share or what the
    /// client asked for while the step stood, and never down.
    #[test]
    fn a_step_goes_back_no_further_than_the_share_or_the_ask() {
        for (share, ask, to) in [
            (0, 0, 900),
            (0, 700, 700),
            (600, 700, 600),
            (600, 0, 600),
            (0, 950, 900),
            (400, 0, 500),
            (0, 300, 500),
        ] {
            assert_eq!(restore_bound(900, 500, share, ask), to, "{share} {ask}");
        }
        use punktfunk_core::abr::headroom::{EncodeHeadroom, Outcome, Zone};
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let interval = f.st.live.geometry.interval();
        let now = std::time::Instant::now();
        f.st.headroom = EncodeHeadroom::new(interval, true, now);
        let from = f.st.live.bitrate_kbps;
        let ask = f.st.shared.client_ask_kbps.clone();
        ask.store(from, Ordering::Relaxed);
        let out: Outcome = f.st.headroom.tick(now);
        // A step down forgets the ask before it: the client made it at the old rate.
        f.st.step_rate(from / 2, &out);
        assert_eq!(
            (f.st.live.bitrate_kbps, ask.load(Ordering::Relaxed)),
            (from / 2, 0)
        );
        // The client cuts to three quarters while the step stands: the way back ends there.
        ask.store(from / 4 * 3, Ordering::Relaxed);
        let back = Outcome {
            zone: Zone::Restored,
            ..out
        };
        f.st.step_rate(from, &back);
        assert_eq!(f.st.live.bitrate_kbps, from / 4 * 3);
        // An ask at the stepped rate leaves nothing to go back to, and nothing is retargeted.
        let before = asked.lock().unwrap().len();
        f.st.step_rate(from / 2, &out);
        ask.store(from / 2, Ordering::Relaxed);
        f.st.step_rate(from, &back);
        assert_eq!(f.st.live.bitrate_kbps, from / 2);
        assert_eq!(asked.lock().unwrap().len(), before + 1);
    }

    /// A FEC proposal that comes back to the applied one before the encoder settled the ask
    /// puts the encoder back on the applied FEC's rate.
    #[test]
    fn a_reverted_fec_proposal_asks_the_encoder_back() {
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        f.st.live.enc = Box::new(Retargets(asked.clone()));
        let applied = f.st.fec.last;
        f.st.fec.requested.store(applied, Ordering::Release);
        f.st.on_fec_moved();
        let back = f.st.enc_derive(applied).enc_kbps(f.st.live.bitrate_kbps);
        assert_eq!(
            *asked.lock().unwrap(),
            [u64::from(back) * 1000],
            "left on the abandoned rate"
        );
        assert_eq!(f.st.fec.pending, Some((applied, back)));
    }

    /// A downward rate the encoder could not be rebuilt at leaves the session on its old rate,
    /// and the client is told so; the frame on the wire stays open for the encoder it belongs to.
    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "VideoToolbox opens the 16x16 test size, so no rebuild is refused"
    )]
    fn a_failed_rate_rebuild_tells_the_client_the_rate_kept() {
        let mut f = super::super::swap::tests::fake();
        let (tx, rx) = std::sync::mpsc::channel();
        f.st.ends.bitrate_rx = rx;
        let (retarget_tx, mut retarget_rx) = tokio::sync::mpsc::unbounded_channel();
        f.st.ends.retarget_tx = retarget_tx;
        f.st.clock.wire_frame_open = true;
        let (kept, au_seq) = (f.st.live.bitrate_kbps, f.st.clock.au_seq);
        tx.send(kept / 2).expect("the loop's end is open");
        f.st.on_bitrate_request();
        assert_eq!(
            f.st.live.bitrate_kbps, kept,
            "the test encoder opened; this check needs a refusal"
        );
        assert_eq!(
            retarget_rx.try_recv().ok(),
            Some((kept, AckReason::EncoderLimit)),
            "the client still believes the lower rate"
        );
        assert_eq!(
            f.st.clock.au_seq, au_seq,
            "a failed open closed the old encoder's frame"
        );
        assert!(f.st.clock.wire_frame_open);
    }

    /// A torn reference raised inside the cooldown of the IDR before it is repaired once that
    /// cooldown ends, never dropped as an echo.
    #[test]
    fn a_host_repair_inside_the_cooldown_waits_then_lands() {
        let mut f = super::super::swap::tests::fake();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        f.st.live.enc = Box::new(CountsKeyframes(asked.clone()));
        f.st.clock.last_forced_idr = Some(std::time::Instant::now());
        f.st.live.asks.idr = true;
        f.st.on_recovery_requests();
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "inside the cooldown"
        );
        f.st.clock.last_forced_idr =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
        f.st.on_recovery_requests();
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the repair was dropped"
        );
    }

    use super::*;
    use crate::encode::Encoder;
    use std::time::{Duration, Instant};

    /// Drives [`KeyframeGate`] like the encode loop: a request every `step` from `t`, each
    /// answered by the verdict, a forced IDR stamping `last_idr`. Returns the forced IDRs'
    /// `(offset_ms, unhealed, cooldown)`.
    fn storm(
        gate: &mut KeyframeGate,
        base: Duration,
        t0: Instant,
        last_idr: &mut Option<Instant>,
        from_ms: u64,
        to_ms: u64,
        step_ms: u64,
    ) -> Vec<(u64, u32, Duration)> {
        let mut forced = Vec::new();
        let mut ms = from_ms;
        while ms < to_ms {
            let now = t0 + Duration::from_millis(ms);
            if let KeyframeVerdict::Force {
                cooldown, unhealed, ..
            } = gate.decide(now, base, *last_idr, None, false)
            {
                *last_idr = Some(now);
                forced.push((ms, unhealed, cooldown));
            }
            ms += step_ms;
        }
        forced
    }

    /// A client that asks again after every IDR has landed is not healed by IDRs: the
    /// cooldown doubles to the cap and holds there; a cooldown it stays quiet through, or an
    /// episode gap, puts the next loss back on the base cooldown.
    #[test]
    fn an_idr_the_client_reasks_after_backs_the_cooldown_off_to_the_cap() {
        let base = Duration::from_millis(750);
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut gate = KeyframeGate::default();
        let mut last_idr = None;
        // Requests every 230 ms for 10 s: the first forces, the rest land past the flight.
        let forced = storm(&mut gate, base, t0, &mut last_idr, 0, 10_000, 230);
        let shape: Vec<_> = forced.iter().map(|&(_, u, c)| (u, c)).collect();
        assert_eq!(
            &shape[..4],
            &[(0, base), (1, ms(1500)), (2, ms(3000)), (3, ms(3000))],
            "double, then hold at the cap"
        );
        assert!(shape[4..]
            .iter()
            .all(|&(u, c)| u >= IDR_STORM && c == ms(3000)));
        assert!(
            forced.len() < 10_000 / 750 / 2,
            "{} IDRs in 10 s is the storm, not the backoff",
            forced.len()
        );
        // Quiet through a whole cooldown after the last IDR: the next loss starts over.
        let (last_ms, ..) = *forced.last().unwrap();
        let quiet = t0 + ms(last_ms + 3_500);
        assert!(matches!(
            gate.decide(quiet, base, last_idr, None, false),
            KeyframeVerdict::Force { unhealed: 0, cooldown, .. } if cooldown == base
        ));
        last_idr = Some(quiet);
        // One late re-ask inside the cooldown forces, then a long healthy silence: the old
        // episode's request must not turn the next unrelated loss into an unhealed IDR.
        assert!(matches!(
            gate.decide(quiet + ms(500), base, last_idr, None, false),
            KeyframeVerdict::Force { unhealed: 1, .. }
        ));
        assert!(matches!(
            gate.decide(quiet + Duration::from_secs(600), base, last_idr, None, false),
            KeyframeVerdict::Force { unhealed: 0, cooldown, .. } if cooldown == base
        ));
        // The intra-refresh window is capped too, never 8 s.
        assert_eq!(idr_cooldown(Duration::from_secs(2), 3), IDR_COOLDOWN_MAX);
    }

    /// The storm refutes the link the send thread's pacer reads at the [`IDR_STORM`]th
    /// unhealed IDR, not before, and a healed episode after it leaves it refuted.
    #[test]
    fn an_idr_storm_raises_the_pacers_flag() {
        use crate::send_pacing::{Evidence, Refutation};
        let base = Duration::from_millis(750);
        let t0 = Instant::now();
        let refuted = Arc::new(Refutation::default());
        let mut gate = KeyframeGate::new(refuted.clone());
        let mut last_idr = None;
        let early = storm(&mut gate, base, t0, &mut last_idr, 0, 5_060, 230);
        assert!(early.iter().all(|&(_, u, _)| u < IDR_STORM), "{early:?}");
        assert_eq!(refuted.evidence(), None, "raised before the storm");
        let late = storm(&mut gate, base, t0, &mut last_idr, 5_060, 10_000, 230);
        assert_eq!(late[0].1, IDR_STORM);
        assert_eq!(refuted.evidence(), Some(Evidence::IdrStorm));
        let healed = t0 + Duration::from_secs(600);
        assert!(matches!(
            gate.decide(healed, base, last_idr, None, false),
            KeyframeVerdict::Force { unhealed: 0, .. }
        ));
        assert_eq!(refuted.evidence(), Some(Evidence::IdrStorm));
    }

    /// An echo inside an RFI's flight is swallowed twice and then forces with the anchor
    /// distrusted; an echo inside an IDR's flight is the same loss, not an unhealed IDR.
    #[test]
    fn echoes_inside_a_recovery_flight_are_the_same_loss() {
        let base = Duration::from_millis(750);
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut gate = KeyframeGate::default();
        let rfi = Some(t0);
        assert_eq!(
            gate.decide(t0 + ms(100), base, None, rfi, false),
            KeyframeVerdict::RfiEcho { swallowed: 1 }
        );
        assert_eq!(
            gate.decide(t0 + ms(200), base, None, rfi, false),
            KeyframeVerdict::RfiEcho { swallowed: 2 }
        );
        assert!(matches!(
            gate.decide(t0 + ms(250), base, None, rfi, false),
            KeyframeVerdict::Force {
                rfi_unhealed: true,
                unhealed: 0,
                ..
            }
        ));
        // A declined RFI is proof, never an echo.
        let mut gate = KeyframeGate::default();
        assert!(matches!(
            gate.decide(t0 + ms(100), base, None, rfi, true),
            KeyframeVerdict::Force {
                rfi_unhealed: false,
                ..
            }
        ));
        // IDR at t0, echo at +200 ms (inside the flight), next loss after the cooldown.
        let idr = Some(t0);
        assert!(matches!(
            gate.decide(t0 + ms(200), base, idr, None, false),
            KeyframeVerdict::Coalesced { .. }
        ));
        assert!(matches!(
            gate.decide(t0 + ms(800), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 0, .. }
        ));
    }

    /// A request the last IDR cannot answer is owed at the cooldown's end, not dropped: one
    /// that names a loss after that IDR, which never counts the IDR as unhealed, or a re-ask
    /// past its flight, which does. The IDR's own echo and a declined RFI for frames before
    /// it are not owed, and a client that confirmed a frame since is owed nothing.
    #[test]
    fn a_request_the_idr_cannot_answer_is_owed_at_the_cooldowns_end() {
        let base = Duration::from_millis(750);
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let idr = Some(t0);
        let new_loss = Ask {
            rfi_declined: true,
            after_idr: true,
            anchor_failed: false,
        };
        let mut gate = KeyframeGate::default();
        assert!(matches!(
            gate.decide(t0 + ms(600), base, idr, None, new_loss),
            KeyframeVerdict::Coalesced { .. }
        ));
        assert_eq!(gate.serve_owed(t0 + ms(700), base, idr, false), None);
        assert_eq!(
            gate.serve_owed(t0 + ms(750), base, idr, false),
            Some((base, 0))
        );
        assert!(!gate.owes());

        let mut gate = KeyframeGate::default();
        gate.decide(t0 + ms(100), base, idr, None, false);
        gate.decide(t0 + ms(150), base, idr, None, true);
        assert!(!gate.owes(), "an echo, and frames before the IDR");

        let mut gate = KeyframeGate::default();
        gate.decide(t0 + ms(600), base, idr, None, new_loss);
        assert_eq!(gate.serve_owed(t0 + ms(800), base, idr, true), None);
        assert!(!gate.owes(), "healed");

        // A lost IDR re-asked twice: the second waits out the doubled cooldown, then goes.
        let mut gate = KeyframeGate::default();
        assert!(matches!(
            gate.decide(t0 + ms(400), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 1, .. }
        ));
        let idr = Some(t0 + ms(400));
        assert!(matches!(
            gate.decide(t0 + ms(900), base, idr, None, false),
            KeyframeVerdict::Coalesced { .. }
        ));
        assert_eq!(gate.serve_owed(t0 + ms(1_800), base, idr, false), None);
        assert_eq!(
            gate.serve_owed(t0 + ms(1_900), base, idr, false),
            Some((base * 4, 2))
        );
    }

    /// A request is a new loss only when every frame it names follows the last keyframe,
    /// and a failed anchor only from the last anchor on.
    #[test]
    fn an_ask_is_judged_by_the_frames_it_names() {
        let ask = |first: Option<u32>, failed| {
            Ask::naming(first.is_some(), first, failed, Some(100), Some(110))
        };
        assert!(ask(Some(101), None).after_idr);
        assert!(!ask(Some(100), None).after_idr, "the keyframe itself");
        assert!(!ask(Some(90), None).after_idr);
        assert_eq!(ask(None, None), Ask::default());
        let failed = ask(None, Some(110));
        assert!(failed.after_idr && failed.anchor_failed);
        assert!(!ask(None, Some(109)).anchor_failed, "an older anchor");
        assert!(Ask::naming(true, Some(2), None, Some(u32::MAX), None).after_idr);
        assert!(!Ask::naming(true, Some(5), None, None, None).after_idr);
    }

    /// A keyframe ask that names a frame from the anchor on says the anchor failed: it is no
    /// echo of the loss that anchor answers, and no sign an IDR failed.
    #[test]
    fn a_failed_anchor_is_no_echo() {
        let t0 = Instant::now();
        let failed = Ask {
            rfi_declined: false,
            after_idr: true,
            anchor_failed: true,
        };
        let mut gate = KeyframeGate::default();
        let at = t0 + Duration::from_millis(30);
        assert!(matches!(
            gate.decide(at, Duration::from_millis(750), None, Some(t0), failed),
            KeyframeVerdict::Force {
                unhealed: 0,
                rfi_unhealed: false,
                ..
            }
        ));
    }

    /// A lost IDR: the client's re-ask past its flight forces at once, not when the cooldown
    /// ends, and doubles the cooldown, so a client that still asks gets no third IDR early.
    /// A declined RFI inside the cooldown still coalesces.
    #[test]
    fn a_reask_past_the_idrs_flight_forces_once() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let base = IDR_COOLDOWN_FULL;
        let mut gate = KeyframeGate::default();
        assert!(matches!(
            gate.decide(t0, base, None, None, false),
            KeyframeVerdict::Force { unhealed: 0, .. }
        ));
        let idr = Some(t0);
        assert!(matches!(
            gate.decide(t0 + ms(100), base, idr, None, true),
            KeyframeVerdict::Coalesced { .. }
        ));
        assert!(matches!(
            gate.decide(t0 + ms(520), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 1, cooldown, .. } if cooldown == ms(1_500)
        ));
        let idr = Some(t0 + ms(520));
        assert!(matches!(
            gate.decide(t0 + ms(1_020), base, idr, None, false),
            KeyframeVerdict::Coalesced { unhealed: 1, .. }
        ));
        // A measured link, 2 ms round trip at 60 Hz: the IDR left 10 ms after the force, so
        // its flight ends at 45 ms.
        let mut gate = KeyframeGate::default();
        let frame = Duration::from_micros(16_667);
        gate.measure(ms(2), frame, None);
        gate.decide(t0, base, None, None, false);
        let idr = Some(t0);
        gate.measure(ms(2), frame, Some(t0 + ms(10)));
        assert!(matches!(
            gate.decide(t0 + ms(40), base, idr, None, false),
            KeyframeVerdict::Coalesced { unhealed: 0, .. }
        ));
        assert!(matches!(
            gate.decide(t0 + ms(120), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 1, .. }
        ));
    }

    /// An IDR that landed: echoes inside its flight, a declined RFI past it and an RFI's own
    /// echo send nothing; the next loss after the cooldown forces on the base cooldown.
    #[test]
    fn a_landed_idr_takes_no_second_one_inside_the_cooldown() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let base = IDR_COOLDOWN_FULL;
        let mut gate = KeyframeGate::default();
        gate.decide(t0, base, None, None, false);
        let idr = Some(t0);
        gate.measure(ms(2), Duration::from_micros(16_667), Some(t0 + ms(10)));
        let verdicts = [
            gate.decide(t0 + ms(40), base, idr, None, false),
            gate.decide(t0 + ms(200), base, idr, None, true),
            gate.decide(t0 + ms(400), base, idr, Some(t0 + ms(380)), false),
        ];
        assert!(
            matches!(
                verdicts,
                [
                    KeyframeVerdict::Coalesced { .. },
                    KeyframeVerdict::Coalesced { .. },
                    KeyframeVerdict::RfiEcho { swallowed: 1 },
                ]
            ),
            "{verdicts:?}"
        );
        assert!(matches!(
            gate.decide(t0 + Duration::from_secs(5), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 0, cooldown, .. } if cooldown == base
        ));
    }

    /// A large IDR on a slow link: a re-ask while it is still leaving, or within a round trip
    /// and two periods of its last packet, is an echo; one past that forces.
    #[test]
    fn a_large_idr_is_in_flight_until_it_has_left() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let base = IDR_COOLDOWN_FULL;
        let frame = Duration::from_micros(16_667);
        let mut gate = KeyframeGate::default();
        let before = Some(t0 - Duration::from_secs(5));
        gate.measure(ms(6), frame, before);
        gate.decide(t0, base, None, None, false);
        let idr = Some(t0);
        assert!(matches!(
            gate.decide(t0 + ms(100), base, idr, None, false),
            KeyframeVerdict::Coalesced { unhealed: 0, .. }
        ));
        gate.measure(ms(6), frame, Some(t0 + ms(120)));
        assert!(matches!(
            gate.decide(t0 + ms(150), base, idr, None, false),
            KeyframeVerdict::Coalesced { unhealed: 0, .. }
        ));
        assert!(matches!(
            gate.decide(t0 + ms(170), base, idr, None, false),
            KeyframeVerdict::Force { unhealed: 1, .. }
        ));
    }

    /// On a measured link an RFI's echo is what lands inside its flight: a keyframe ask past
    /// it says the anchor did not take, and forces with the anchor distrusted.
    #[test]
    fn an_ask_past_the_anchors_measured_flight_forces() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut gate = KeyframeGate::default();
        gate.measure(ms(2), Duration::from_micros(16_667), None);
        let rfi = Some(t0);
        assert_eq!(
            gate.decide(t0 + ms(50), IDR_COOLDOWN_FULL, None, rfi, false),
            KeyframeVerdict::RfiEcho { swallowed: 1 }
        );
        assert!(matches!(
            gate.decide(t0 + ms(100), IDR_COOLDOWN_FULL, None, rfi, false),
            KeyframeVerdict::Force {
                rfi_unhealed: true,
                unhealed: 0,
                ..
            }
        ));
    }

    /// A recovery cadence at the client's flush cooldown is attributed to the client's backlog
    /// shedding, not to a host display disturbance. The cases derive from `FLUSH_COOLDOWN`, so
    /// they hold if the cooldown is retuned.
    #[test]
    fn a_recovery_cadence_on_the_clients_cooldown_is_not_blamed_on_the_display() {
        let flush = punktfunk_core::reanchor::FLUSH_COOLDOWN;
        assert!(matches_client_flush_cadence(flush), "the field reading");
        assert!(matches_client_flush_cadence(flush + flush / 20));
        assert!(matches_client_flush_cadence(flush - flush / 20));

        assert!(!matches_client_flush_cadence(flush / 2));
        assert!(!matches_client_flush_cadence(flush * 2));
        assert!(!matches_client_flush_cadence(flush + flush / 5));
        assert!(!matches_client_flush_cadence(std::time::Duration::ZERO));
    }

    /// Encoder whose in-place retarget answer is scripted; every other trait
    /// method keeps its default. `asks` records the rates it was offered.
    struct RetargetEnc {
        accepts: bool,
        asks: Vec<u64>,
    }

    impl crate::encode::Encoder for RetargetEnc {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
        fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
            self.asks.push(bps);
            self.accepts
        }
    }

    /// A budget-identity codec changes parity without changing its encoder
    /// rate, so its proposal publishes directly to the packetizer.
    #[test]
    fn on_fec_moved_applies_identity_budget_fec_without_a_retarget() {
        let applied = AtomicU8::new(10);
        let mut last_fec = 10;
        publish_fec(&applied, &mut last_fec, 30);
        assert_eq!(last_fec, 30);
        assert_eq!(applied.load(Ordering::Relaxed), 30);
    }

    /// An asynchronous encoder has only queued the rate when it returns true:
    /// it is asked, and parity stays where it was with the proposal standing.
    #[test]
    fn on_fec_moved_asks_an_asynchronous_encoder_and_waits() {
        let applied = AtomicU8::new(10);
        let requested = AtomicU8::new(30);
        let mut last_fec = 10;
        let mut enc = RetargetEnc {
            accepts: true,
            asks: Vec::new(),
        };
        assert_eq!(
            fec_retarget(
                false,
                |bps| enc.reconfigure_bitrate(bps),
                12_000_000,
                &applied,
                &requested,
                &mut last_fec,
                30,
            ),
            FecMove::Pending
        );
        assert_eq!(enc.asks, [12_000_000], "the encoder was asked");
        assert_eq!(last_fec, 10);
        assert_eq!(applied.load(Ordering::Relaxed), 10);
        assert_eq!(requested.load(Ordering::Relaxed), 30, "the proposal stands");
    }

    /// Settled: parity follows an encoder that made room for it, and is held
    /// behind one that stayed above the rate the new parity leaves.
    #[test]
    fn a_settled_retarget_moves_parity_only_inside_the_budget() {
        for moved in [true, false] {
            let target = AtomicU8::new(10);
            let requested = AtomicU8::new(30);
            let mut last_fec = 10;
            assert_eq!(
                settle_fec(moved, &target, &requested, &mut last_fec, 30),
                moved
            );
            let (fec, slot) = if moved { (30, 30) } else { (10, 10) };
            assert_eq!(last_fec, fec, "{moved}");
            assert_eq!(target.load(Ordering::Relaxed), fec, "{moved}");
            assert_eq!(requested.load(Ordering::Relaxed), slot, "{moved}");
        }
    }

    /// The `want == prev` leg aside, [`StreamState::on_fec_moved`] is this helper:
    /// an accepted retarget publishes the requested FEC to `fec_target` and
    /// `last_fec` together.
    #[test]
    fn on_fec_moved_applies_the_proposal_once_the_encoder_accepts() {
        let applied = AtomicU8::new(10);
        let requested = AtomicU8::new(30);
        let mut last_fec = 10;
        let mut enc = RetargetEnc {
            accepts: true,
            asks: Vec::new(),
        };
        assert_eq!(
            fec_retarget(
                true,
                |bps| enc.reconfigure_bitrate(bps),
                12_000_000,
                &applied,
                &requested,
                &mut last_fec,
                30,
            ),
            FecMove::Published
        );
        assert_eq!(enc.asks, [12_000_000]);
        assert_eq!(last_fec, 30);
        assert_eq!(applied.load(Ordering::Relaxed), 30);
        assert_eq!(requested.load(Ordering::Relaxed), 30);
    }

    /// A refused retarget leaves applied FEC and `last_fec` untouched and hands
    /// the request slot back to the applied value.
    #[test]
    fn on_fec_moved_refusal_keeps_the_previous_fec() {
        let applied = AtomicU8::new(10);
        let requested = AtomicU8::new(30);
        let mut last_fec = 10;
        let mut enc = RetargetEnc {
            accepts: false,
            asks: Vec::new(),
        };
        assert_eq!(
            fec_retarget(
                true,
                |bps| enc.reconfigure_bitrate(bps),
                12_000_000,
                &applied,
                &requested,
                &mut last_fec,
                30,
            ),
            FecMove::Held
        );
        assert_eq!(last_fec, 10);
        assert_eq!(applied.load(Ordering::Relaxed), 10);
        assert_eq!(requested.load(Ordering::Relaxed), 10);
    }

    /// The refusal's compare-exchange must not clobber a proposal the control
    /// task wrote after the refused one: the reset applies only to the slot
    /// still holding the value this call was asked to move.
    #[test]
    fn on_fec_moved_refusal_does_not_clobber_a_newer_proposal() {
        let applied = AtomicU8::new(10);
        // Control raced ahead: the slot holds a newer proposal than the refused 30.
        let requested = AtomicU8::new(50);
        let mut last_fec = 10;
        let mut enc = RetargetEnc {
            accepts: false,
            asks: Vec::new(),
        };
        assert_eq!(
            fec_retarget(
                true,
                |bps| enc.reconfigure_bitrate(bps),
                12_000_000,
                &applied,
                &requested,
                &mut last_fec,
                30,
            ),
            FecMove::Held
        );
        assert_eq!(last_fec, 10);
        assert_eq!(applied.load(Ordering::Relaxed), 10);
        assert_eq!(requested.load(Ordering::Relaxed), 50);
    }

    #[test]
    fn the_two_client_cooldowns_are_distinguishable_and_both_excluded_from_display_blame() {
        let flush = punktfunk_core::reanchor::FLUSH_COOLDOWN;
        let no_video = punktfunk_core::reanchor::NO_VIDEO_RETRY;
        assert_ne!(
            flush, no_video,
            "identical cooldowns make the host's verdict a coin flip"
        );
        // Neither may fall inside the other's ±10% band, or the period stops discriminating.
        assert!(!matches_client_flush_cadence(no_video));
        assert!(!matches_client_no_video_cadence(flush));
        // Both are client software cooldowns: never the metronomic display-disturbance branch.
        assert!(matches_client_recovery_cooldown(flush));
        assert!(matches_client_recovery_cooldown(no_video));
        // A real periodic disturbance still reaches that branch.
        assert!(!matches_client_recovery_cooldown(flush * 3));
        assert!(!matches_client_recovery_cooldown(std::time::Duration::ZERO));
    }
}

#[cfg(test)]
mod loss_mode_tests {
    use super::*;

    /// A lossy window turns confirmed references on, with the newest confirmed frame as the
    /// floor once there is one, and they hold ten seconds past the last such window.
    #[test]
    fn loss_mode_holds_ten_seconds_past_the_last_lossy_window() {
        let t0 = std::time::Instant::now();
        let s = std::time::Duration::from_secs;
        let acked = 40u64 << 16 | 0b11;
        let mut m = LossMode::default();
        assert_eq!(
            m.floor(false, acked, 42, t0),
            None,
            "a clean link keeps the chain"
        );
        let none = crate::native::wiring::NONE_ACKED;
        assert_eq!(m.floor(true, none, 42, t0), None, "nothing confirmed yet");
        assert!(m.is_on());
        let want = crate::encode::Acked {
            last: 40,
            mask: 0b11,
        };
        assert_eq!(m.floor(false, acked, 43, t0 + s(9)), Some(want));
        assert_eq!(m.floor(false, acked, 44, t0 + s(10)), None);
        assert!(!m.is_on());
    }
}

#[cfg(test)]
mod resend_ring_tests {
    use super::ResendRing;

    /// A plaintext packet whose header says where it sits; the rest is filler.
    fn packet(frame: u32, base: u32, shard: u16, k: u16, m: u16, len: usize) -> Vec<u8> {
        let mut p = vec![0u8; len.max(30)];
        p[8..12].copy_from_slice(&frame.to_le_bytes());
        p[18..22].copy_from_slice(&base.to_le_bytes());
        p[22..24].copy_from_slice(&shard.to_le_bytes());
        p[24..26].copy_from_slice(&k.to_le_bytes());
        p[26..28].copy_from_slice(&m.to_le_bytes());
        p
    }

    fn frame(r: &mut ResendRing, index: u32, packets: usize, len: usize) {
        r.begin(index);
        for s in 0..packets as u16 {
            r.note(&mut packet(index, 0, s, packets as u16, 0, len));
        }
    }

    /// The ring keeps the last three frames and gives up the oldest first when the bytes
    /// run over, never the frame in progress.
    #[test]
    fn the_ring_holds_the_last_frames_and_sheds_the_oldest() {
        let mut r = ResendRing::default();
        for f in 0..5u32 {
            frame(&mut r, f, 2, 1000);
        }
        assert!(r.pick(1, &[0]).is_none());
        assert_eq!(r.pick(4, &[0, 1]).unwrap().0.len(), 2);
        frame(&mut r, 9, 80, 64 * 1024);
        r.note(&mut packet(9, 0, 80, 81, 0, 10));
        assert!(
            r.pick(3, &[0]).is_none() && r.pick(4, &[0]).is_none(),
            "over the cap"
        );
        assert_eq!(
            r.pick(9, &[80]).unwrap().0.len(),
            1,
            "never the frame in progress"
        );
    }

    /// A name picks the packet the client's reassembler means: data by its index in the AU,
    /// parity numbered after all the data in block order. Another frame's packets never.
    #[test]
    fn a_name_picks_the_shard_the_client_means() {
        let mut r = ResendRing::default();
        r.begin(7);
        // Block 0: 4 data + 2 parity; block 1 at base 4: 3 data + 2 parity. 7 data in all.
        for s in 0..6 {
            r.note(&mut packet(7, 0, s, 4, 2, 40));
        }
        for s in 0..5 {
            r.note(&mut packet(7, 4, s, 3, 2, 40));
        }
        r.note(&mut packet(8, 0, 2, 4, 2, 40));
        let (picked, _) = r.pick(7, &[2, 8, 9]).unwrap();
        let at = |p: &[u8]| (p[18], p[22]);
        let got: Vec<(u8, u8)> = picked.iter().map(|p| at(p)).collect();
        assert_eq!(got, [(0, 2), (0, 5), (4, 3)]);
    }

    /// A sealed host session that taps its plaintext, as the send loop runs it.
    fn tapped_session() -> punktfunk_core::session::Session {
        use punktfunk_core::config::{Config, FecConfig, FecScheme, Role};
        use punktfunk_core::crypto::{MediaKeys, MediaSuite};
        let cfg = Config {
            role: Role::Host,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 10,
                max_data_per_block: 64,
            },
            shard_payload: 1408,
            max_frame_bytes: 8 << 20,
            loopback_drop_period: 0,
        };
        let media = punktfunk_core::session::MediaV2 {
            clock_origin_ns: 0,
            keys: Some(MediaKeys::derive(&[7; 32], MediaSuite::Aes128Gcm)),
            clock: None,
            clear_placement: false,
        };
        let (tp, _) = punktfunk_core::transport::loopback_pair(0, 0);
        let mut s = punktfunk_core::session::Session::new(cfg, media, Box::new(tp)).unwrap();
        s.tap_plaintext(true);
        s
    }

    /// A NACK resend from the ring, which keeps the tap's own buffers, matches one resealed
    /// from copies taken as the frame was drained: a one-chunk frame, a pipelined one, and
    /// after the ring wrapped and shed many times.
    #[test]
    fn a_resend_from_moved_buffers_matches_one_from_copies() {
        let (mut host, mut twin) = (tapped_session(), tapped_session());
        let mut pacer = crate::send_pacing::Pacer::new(Default::default(), None);
        let (mut ring, mut copies) = (ResendRing::default(), ResendRing::default());
        // 400 KB crosses the pipelined seal's 256 data shards; 4.6 MB sheds older frames.
        let sizes = [8 << 10, 400 << 10, 30 << 10, 4600 << 10, 600 << 10];
        let names: Vec<u16> = (0..400).step_by(37).collect();
        let mut resent = 0;
        for i in 0..30u32 {
            let len = sizes[i as usize % sizes.len()];
            let au: Vec<u8> = (0..len).map(|b| (b as u32 ^ (i * 97)) as u8).collect();
            let r = Some(&mut ring);
            super::super::paced_submit(&mut host, &au, i.into(), 0, i, &mut pacer, r).unwrap();
            copies.begin(i);
            twin.seal_frame_chunks_at(&au, i.into(), 0, i, &mut |_, _| Ok(()))
                .unwrap();
            twin.drain_plaintext(|p| copies.note(&mut p.clone()));
            for f in i.saturating_sub(2)..=i {
                let resend = |s: &mut punktfunk_core::session::Session, r: &ResendRing| {
                    let (plain, _) = r.pick(f, &names)?;
                    Some(
                        plain
                            .iter()
                            .map(|p| s.reseal(p).unwrap())
                            .collect::<Vec<_>>(),
                    )
                };
                let ours = resend(&mut host, &ring);
                assert_eq!(ours, resend(&mut twin, &copies), "frame {f} after {i}");
                resent += ours.map_or(0, |p| p.len());
            }
        }
        assert!(resent > 100, "{resent} packets resent");
    }

    /// Buffers circulate between the tap and the ring and are not allocated again: across
    /// frames of mixed sizes, ones the byte cap sheds included, every buffer the ring holds
    /// after the warm-up is one it held before, at the same capacity.
    #[test]
    fn the_tap_and_the_ring_reuse_their_buffers() {
        let mut session = tapped_session();
        let mut r = ResendRing::default();
        // Four sizes against three frame slots, so each slot holds each size in turn.
        let sizes = [100 << 10, 4600 << 10, 1 << 20, 20 << 10];
        let mut warm = std::collections::HashSet::new();
        for i in 0..40u32 {
            let au = vec![0x5a; sizes[i as usize % sizes.len()]];
            r.begin(i);
            session
                .seal_frame_chunks_at(&au, 0, 0, i, &mut |_, _| Ok(()))
                .unwrap();
            session.drain_plaintext(|p| r.note(p));
            let held = r.frames.iter().chain(&r.shed).flat_map(|f| &f.wires);
            let held = held.map(|w| (w.as_ptr(), w.capacity()));
            if i < 24 {
                warm.extend(held);
            } else {
                for b in held {
                    assert!(
                        warm.contains(&b),
                        "frame {i}: a buffer new since the warm-up"
                    );
                }
            }
        }
        assert!(r.frames.len() + r.shed.len() <= 3);
    }

    /// p50 µs to hand a frame's tapped plaintext to the ring, at 100 KB, 1 MB and 4 MB:
    /// `cargo test -p punktfunk-host --release ring_note_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints a timing"]
    fn ring_note_cost() {
        let mut session = tapped_session();
        let mut r = ResendRing::default();
        for kb in [100, 1024, 4096] {
            let frame = vec![0x5a; kb * 1024];
            let mut ns = Vec::new();
            for i in 0..200u32 {
                r.begin(i);
                session
                    .seal_frame_chunks_at(&frame, 0, 0, i, &mut |_, _| Ok(()))
                    .unwrap();
                let t0 = std::time::Instant::now();
                session.drain_plaintext(|p| r.note(p));
                ns.push(t0.elapsed().as_nanos());
            }
            ns.sort_unstable();
            println!("{kb} KB: note p50 {:.1} us", ns[ns.len() / 2] as f64 / 1e3);
        }
    }
}
