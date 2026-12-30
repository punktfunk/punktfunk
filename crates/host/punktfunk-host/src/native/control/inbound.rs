//! The control stream's inbound messages: [`ControlTask::on_frame`] decodes a frame by its
//! type and hands it to that message's method. Each answers on the control stream or hands the
//! change to the data plane, and returns whether the task goes on.

use super::*;
use crate::native::wiring::FormatAsk;

impl ControlTask {
    pub(super) async fn on_frame(&mut self, frame: std::io::Result<(u64, Vec<u8>)>) -> Step {
        use v2msg::decode;
        let (ty, body) = frame?;
        if let Some(ev) = v2msg::decode_input_event(ty, &body) {
            self.on_input_edge(ev).await
        } else if let Ok(req) = decode::<Reconfigure>(ty, &body) {
            self.on_reconfigure(req).await
        } else if let Ok(id) = decode::<punktfunk_core::quic::PadIdentity>(ty, &body) {
            self.on_pad_identity(id)
        } else if let Ok(req) = decode::<v2msg::Screens>(ty, &body) {
            self.on_screens(req)
        } else if let Ok(req) = decode::<v2msg::VideoPause>(ty, &body) {
            self.on_video_pause(req)
        } else if let Ok(req) = decode::<SetBitrate>(ty, &body) {
            self.on_set_bitrate(req).await
        } else if let Ok(ack) = decode::<punktfunk_core::quic::ShardPayloadAck>(ty, &body) {
            self.on_shard_ack(ack)
        } else if let Ok(req) = decode::<ProbeShaped>(ty, &body) {
            self.on_probe(req).await
        } else if let Ok(probe) = decode::<ClockProbe>(ty, &body) {
            self.on_clock_probe(probe).await
        } else if let Ok(m) = decode::<punktfunk_core::quic::CursorRenderMode>(ty, &body) {
            self.on_cursor_mode(m)
        } else if let Ok(ctl) = decode::<ClipControl>(ty, &body) {
            self.on_clip_control(ctl).await
        } else if let Ok(offer) = decode::<ClipOffer>(ty, &body) {
            self.on_clip_offer(offer)
        } else if let Ok(ask) = decode::<punktfunk_core::quic::DragAsk>(ty, &body) {
            self.on_drag_ask(ask).await
        } else if let Ok(end) = decode::<punktfunk_core::quic::DragEnd>(ty, &body) {
            self.on_drag_end(end).await
        } else if punktfunk_core::quic::v2::dgram::RetiredFeedback::reads(ty) {
            self.on_retired_feedback(ty, &body)
        } else {
            tracing::debug!(ty, "control frame of a type this host does not read");
            Ok(())
        }
    }

    /// A key edge off the control stream, into the datagram plane's queue ([`offer_edge`]).
    /// A button's release first settles an open ask about a drag.
    async fn on_input_edge(&mut self, ev: InputEvent) -> Step {
        if ev.kind == InputKind::MouseButtonUp {
            self.on_drag_release().await?;
        }
        let task = &self.task;
        offer_edge(
            ev,
            &task.session_grants,
            &task.input_tx,
            &task.counters,
            &mut self.denied,
        )
        .await;
        Ok(())
    }

    /// Whether the session may change its capture's format now: not a mirror, not a joiner
    /// while its display is held, and no codec or HDR ask pending.
    fn format_open(&self) -> bool {
        self.task.format_change_ok
            && !self.task.held()
            && self.asked == 0
            && self.asked_hdr.is_none()
    }

    /// A codec ask: the client cannot decode `exclude`. The stream thread rebuilds when the
    /// format is open ([`Self::format_open`]) and another codec is left; otherwise the ask is
    /// refused at once.
    async fn on_codec_ask(&mut self, exclude: u8) -> Step {
        let mut to = None;
        if self.format_open() {
            self.excluded |= exclude;
            let left = self.task.client_codecs & !self.excluded;
            let t = &self.task;
            to = next_codec(t.codec, left, t.host_codecs, t.preferred_codec);
        }
        match to {
            Some(to) if self.task.ends.format_tx.send(FormatAsk::Codec(to)).is_ok() => {
                self.asked = exclude;
                tracing::info!(from = ?self.task.codec, ?to, "codec change accepted — rebuilding");
                Ok(())
            }
            _ => {
                tracing::info!(codec = ?self.task.codec, excluded = exclude,
                    "codec change refused (no other codec, PyroWave, a shared \
                     capture, or one already pending)");
                let ack = Reconfigured {
                    accepted: false,
                    mode: self.held.mode(),
                    exclude_codecs: exclude,
                    hdr: None,
                };
                self.send(&ack).await
            }
        }
    }

    /// An HDR ask: the stream thread runs the format rule again with the client's wish when the
    /// format is open ([`Self::format_open`]), at the pace [`HdrTurn`] keeps; otherwise the ask
    /// is refused at once. A newer ask replaces one still held. The stream thread refuses it
    /// too where the session does not follow its source or shares its display.
    async fn on_hdr_ask(&mut self, hdr: bool) -> Step {
        if self.hdr_turn.deadline().is_some() || self.format_open() {
            self.asked_hdr = Some(hdr);
            return match self.hdr_turn.ask(hdr, std::time::Instant::now()) {
                Some(hdr) => self.hand_on_hdr(hdr).await,
                None => {
                    tracing::info!(hdr, "HDR ask held (rate-limited)");
                    Ok(())
                }
            };
        }
        self.refuse_hdr(hdr).await
    }

    /// The held HDR ask, once [`HdrTurn`] lets it go.
    pub(super) async fn on_hdr_due(&mut self) -> Step {
        match self.hdr_turn.due(std::time::Instant::now()) {
            Some(hdr) => self.hand_on_hdr(hdr).await,
            None => Ok(()),
        }
    }

    /// `hdr` to the stream thread, which answers it ([`Self::on_format_result`]).
    async fn hand_on_hdr(&mut self, hdr: bool) -> Step {
        if self.task.ends.format_tx.send(FormatAsk::Hdr(hdr)).is_ok() {
            tracing::info!(hdr, "HDR ask accepted — rebuilding");
            return Ok(());
        }
        self.asked_hdr = None;
        self.refuse_hdr(hdr).await
    }

    /// Tell the client its HDR ask is refused.
    async fn refuse_hdr(&mut self, hdr: bool) -> Step {
        tracing::info!(
            hdr,
            "HDR ask refused (a mirror, a held display, or an ask already pending)"
        );
        let ack = Reconfigured {
            accepted: false,
            mode: self.held.mode(),
            exclude_codecs: 0,
            hdr: Some(hdr),
        };
        self.send(&ack).await
    }

    /// A `Reconfigure`, as [`reconfigure_ask`] reads it: a codec or HDR ask goes on as one; a mode
    /// switch is acked at once with the mode the client now holds, then handed to the stream
    /// thread with its view, after the size its picture has on the glass when that changed. A
    /// refused switch hands nothing on; a joiner's is refused while its display is held.
    async fn on_reconfigure(&mut self, req: Reconfigure) -> Step {
        let now = std::time::Instant::now();
        let too_soon = self
            .last_accepted_switch
            .is_some_and(|t| now.duration_since(t) < MIN_SWITCH_INTERVAL);
        let (resizes, exact) = self.task.gates.on(self.compositor, self.mode_fixed);
        let req = Reconfigure {
            mode: crate::native::handshake::deliverable_rate(req.mode, exact),
            ..req
        };
        let t = &self.task;
        let live = resizes && !t.held();
        let takes = |w, h| t.terms.encoder.validate_dimensions(t.codec, w, h).is_ok();
        let accepted = match reconfigure_ask(&req, &self.held, t.codec, takes, live, too_soon) {
            Ask::Codec(exclude) => return self.on_codec_ask(exclude).await,
            Ask::Hdr(hdr) => return self.on_hdr_ask(hdr).await,
            Ask::Mode(asked) => Some(asked),
            Ask::Refused => None,
        };
        if let Some(asked) = accepted {
            (self.held, self.asked_at) = (asked, Some(self.told_epoch));
            self.last_accepted_switch = Some(now);
        }
        let ack = Reconfigured {
            accepted: accepted.is_some(),
            mode: self.held.mode(),
            exclude_codecs: 0,
            hdr: None,
        };
        self.send(&ack).await?;
        if let Some(asked) = accepted {
            let sizes = crate::native::wiring::SizesOnGlass {
                picture: (req.display_mm.held()).map(|mm| self.task.conn.picture_mm(mm)),
                monitor: req.monitor_mm.held(),
            };
            if sizes != Default::default() {
                self.task.ends.glass_tx.send(sizes)?;
            }
            self.task.ends.reconfig_tx.send(asked)?;
        }
        Ok(())
    }

    /// Which player a pad is, for the input thread, under the gamepad grant.
    fn on_pad_identity(&mut self, id: punktfunk_core::quic::PadIdentity) -> Step {
        if self.task.session_grants.load(Ordering::Relaxed) & punktfunk_core::quic::GRANT_GAMEPAD
            != 0
            && self
                .task
                .input_tx
                .try_send(super::super::input::ClientInput::PadIdentity(id))
                .is_err()
        {
            tracing::warn!("pad identity dropped: input queue full");
        }
        Ok(())
    }

    /// A layout ask for the stream's screen set. A session without one has dropped the
    /// receiver: the ask is ignored and the task goes on.
    fn on_screens(&mut self, req: v2msg::Screens) -> Step {
        tracing::info!(screens = ?req.screens, "client screens");
        if self.task.ends.screens_tx.send(req.screens).is_err()
            && !std::mem::replace(&mut self.closed.screens_ask, true)
        {
            tracing::debug!("screens ask ignored: this session has no screen set");
        }
        Ok(())
    }

    /// The client shows no video, or shows it again. The loop of each screen follows it
    /// ([`Pause`](crate::native::wiring::Pause)). Ignored in a session that did not agree on the
    /// feature, such as a headset's.
    fn on_video_pause(&mut self, req: v2msg::VideoPause) -> Step {
        if !self.task.takes_pause {
            tracing::debug!(paused = req.paused, "video pause ignored: not agreed");
            return Ok(());
        }
        tracing::info!(paused = req.paused, "client video pause");
        self.task.shared.screens.pause.set(req.paused);
        Ok(())
    }

    /// A rate ask, answered by [`rate::resolve`] and handed to the stream thread, which retargets
    /// the encoder in place where it can, else rebuilds it.
    async fn on_set_bitrate(&mut self, req: SetBitrate) -> Step {
        if self.task.terms.host_decides {
            return self.on_rate_choice(req).await;
        }
        let shared = &self.task.shared;
        let live = shared.live_bitrate.load(Ordering::Relaxed);
        self.link.note_bitrate_ask(req.bitrate_kbps, live);
        let facts = rate::RateFacts {
            pyrowave: self.task.codec == crate::encode::Codec::PyroWave,
            ramp_open: shared.ramp_open.load(Ordering::SeqCst),
            live_kbps: live,
            encode_limit_kbps: shared.encode_limit_kbps.load(Ordering::Relaxed),
            encode_unproven: shared.encode_unproven.load(Ordering::Relaxed),
            share_kbps: self.task.counters.share.share_kbps(),
        };
        let ceiling = &shared.encoder_ceiling;
        let (want, why) = rate::resolve(req.bitrate_kbps, &facts, &mut self.pyrowave_pin, |w| {
            ceiling.lock().unwrap_or_else(|e| e.into_inner()).resolve(w)
        });
        tracing::debug!(
            requested_kbps = req.bitrate_kbps,
            resolved_kbps = want,
            "mid-stream bitrate change requested"
        );
        let ack = bitrate_ack(want, why, self.task.ack_reason);
        self.send(&ack).await?;
        // An ask answered with the live rate has nothing to apply. Sent on, it would undo a
        // step the stream thread took in the meantime.
        if want != live {
            let by = match self.task.terms.bitrate_auto() {
                true => AskedBy::Client,
                false => AskedBy::Fixed,
            };
            self.record_rate(want, by);
            self.task.ends.bitrate_tx.send(want)?;
        }
        Ok(())
    }

    /// A `SetBitrate` where the host's rule decides. Only the user's own choice counts: a rate
    /// fixes it, `0` is Automatic again. The answer names the rate fixed, else the one that runs.
    async fn on_rate_choice(&mut self, req: SetBitrate) -> Step {
        #[cfg(test)]
        super::super::tests::RATE_ASKS.fetch_add(1, Ordering::Relaxed);
        let live = self.task.shared.live_bitrate.load(Ordering::Relaxed);
        let (mut kbps, mut why) = (live, AckReason::Pinned);
        if req.by_user == Some(true) {
            let fixed = (req.bitrate_kbps > 0).then(|| {
                let asked = crate::native::bitrate::resolve_bitrate_kbps(req.bitrate_kbps);
                if self.task.codec == crate::encode::Codec::PyroWave {
                    asked.min(self.task.pyrowave_bounds(&self.held.picture()).1)
                } else {
                    asked
                }
            });
            if let Some(record) = &self.task.shared.record {
                record.chosen(fixed);
            }
            (kbps, why) = (fixed.unwrap_or(live), AckReason::Granted);
            tracing::info!(
                requested_kbps = req.bitrate_kbps,
                fixed_kbps = fixed,
                "the user chose the bitrate"
            );
        }
        let ack = bitrate_ack(kbps, why, self.task.ack_reason);
        self.send(&ack).await
    }

    /// The grow gate: the packetizer may exceed the old size only after this ack. A full queue
    /// or an ended watcher drops it, unlogged, so a client repeating acks costs nothing.
    fn on_shard_ack(&mut self, ack: punktfunk_core::quic::ShardPayloadAck) -> Step {
        if self
            .task
            .ends
            .shard_ack_tx
            .try_send(ack.shard_payload)
            .is_ok()
        {
            tracing::info!(
                shard_payload = ack.shard_payload,
                "client acked shard-payload change"
            );
        }
        Ok(())
    }

    /// A speed-test probe, never past what the ports carry: what a burst learns past them is
    /// loss. Spaced ([`ProbeSpacing`]) unless the session is a diagnostic one.
    async fn on_probe(&mut self, mut req: ProbeShaped) -> Step {
        req.target_kbps = probe_bound(req.target_kbps, self.task.shared.ports);
        let open = self.task.shared.ramp_open.load(Ordering::SeqCst);
        let now = std::time::Instant::now();
        if !self.task.probe_only && !self.probe_spacing.admit(now, is_ramp_length(&req), open) {
            tracing::warn!(
                target_kbps = req.target_kbps,
                "speed-test probe rejected (rate-limited)"
            );
            // The client holds its reports until a probe is answered.
            return self.send(&super::super::stream::declined()).await;
        }
        tracing::info!(
            target_kbps = req.target_kbps,
            duration_ms = req.duration_ms,
            "speed-test probe requested"
        );
        self.task.ends.probe_tx.send(req)?;
        Ok(())
    }

    /// Echoed here, with t2 and t3 in the session clock video pts leave in: no data-plane hop.
    async fn on_clock_probe(&mut self, probe: ClockProbe) -> Step {
        let t2_ns = self.task.clock.to_wire(now_ns());
        let echo = ClockEcho {
            t1_ns: probe.t1_ns,
            t2_ns,
            t3_ns: self.task.clock.to_wire(now_ns()),
        };
        self.send(&echo).await
    }

    /// The data plane edge-detects it per tick (forward and exclude, or composite). Inert
    /// without the cursor cap. One sent before the client heard that the host draws the pointer
    /// is not for this compositor ([`ToldCaps::takes_cursor_mode`]).
    ///
    /// [`ToldCaps::takes_cursor_mode`]: crate::native::caps::ToldCaps::takes_cursor_mode
    fn on_cursor_mode(&mut self, m: punktfunk_core::quic::CursorRenderMode) -> Step {
        if !self.task.told.takes_cursor_mode() {
            tracing::debug!(
                client_draws = m.client_draws,
                "cursor render mode ignored, the host draws the pointer here"
            );
            return Ok(());
        }
        self.task
            .shared
            .cursor_client_draws
            .store(m.client_draws, Ordering::Relaxed);
        tracing::info!(
            client_draws = m.client_draws,
            "cursor render mode set by client"
        );
        Ok(())
    }

    /// Clipboard sync on or off. An ask for on stands until the client asks for off.
    async fn on_clip_control(&mut self, ctl: ClipControl) -> Step {
        self.clip_ask = ctl.enabled.then_some(ctl);
        self.answer_clip(ctl).await
    }

    /// Resolve `ctl` under the operator policy, the live grant and the backend
    /// ([`resolve_clip_control`]), and answer with the state that resolved.
    pub(super) async fn answer_clip(&mut self, ctl: ClipControl) -> Step {
        let granted = self.task.session_grants.load(Ordering::Relaxed)
            & punktfunk_core::quic::GRANT_CLIPBOARD
            != 0;
        let (enabled, resolved_policy, reason) = resolve_clip_control(
            session_clip_policy(pf_clipboard::policy(), self.task.conn.is_web()),
            granted,
            *self.task.clip.available.borrow(),
            ctl,
        );
        self.task.clip_enabled.store(enabled, Ordering::SeqCst);
        // Enable shares the newest copy; disable drops the client's. With no backend there is
        // nothing to drop, and the next one still gets that copy. Inert handle: a dropped send
        // is fine.
        if reason != punktfunk_core::quic::CLIP_REASON_BACKEND_UNAVAILABLE {
            let files = resolved_policy & punktfunk_core::quic::CLIP_POLICY_FILES != 0
                && ctl.flags & punktfunk_core::quic::CLIP_FLAG_FILES != 0;
            let clip = &self.task.clip.cmd_tx;
            let _ = clip.send(ClipCoordCmd::WantsFiles(files));
            let _ = clip.send(ClipCoordCmd::SetEnabled(enabled));
        }
        tracing::info!(
            enabled,
            files = enabled && resolved_policy & punktfunk_core::quic::CLIP_POLICY_FILES != 0,
            "clipboard control"
        );
        let state = ClipState {
            enabled,
            policy: resolved_policy,
            reason,
        };
        self.send(&state).await
    }

    /// The WRITE half of CLIPBOARD: a client selection to install on the host clipboard.
    fn on_clip_offer(&mut self, offer: ClipOffer) -> Step {
        if pf_clipboard::sync_permitted(&self.task.session_grants, &self.task.clip_enabled) {
            tracing::debug!(
                seq = offer.seq,
                kinds = offer.kinds.len(),
                "clipboard offer from client"
            );
            let mimes = offer.kinds.iter().map(|k| k.mime.clone()).collect();
            let _ = self.task.clip.cmd_tx.send(ClipCoordCmd::RemoteOffer {
                seq: offer.seq,
                mimes,
            });
        } else {
            self.denied.note(GrantClass::Clipboard);
        }
        Ok(())
    }

    /// An older client's control-stream report, joined to the datagram's feedback.
    fn on_retired_feedback(&mut self, ty: u64, body: &[u8]) -> Step {
        let fb = self.retired.read(ty, body);
        if let (Some(fb), Some(tx)) = (fb, self.task.feedback_tx.upgrade()) {
            let _ = tx.try_send(fb);
        }
        Ok(())
    }
}

/// What a `Reconfigure` asks of the stream thread.
#[derive(Debug, PartialEq)]
enum Ask {
    /// A mode switch, with the view [`Intent::ask`] keeps for it. The same mode with another
    /// view is a switch too.
    ///
    /// [`Intent::ask`]: crate::native::geometry::Intent::ask
    Mode(crate::native::geometry::Intent),
    /// These `CODEC_*` bits off. The mode and view stay as they run.
    Codec(u8),
    /// SDR (`false`) or the connect's HDR (`true`). The mode and view stay as they run.
    Hdr(bool),
    /// A mode switch refused.
    Refused,
}

/// What `req` asks of a session that holds `held` and encodes `codec`. A mode switch is
/// refused when the backend cannot `live_reconfig`, the session's encoder doesn't take the size
/// (`takes`, asked of width and height), the rate is out of range, or the last switch was
/// `too_soon` ([`MIN_SWITCH_INTERVAL`]).
fn reconfigure_ask(
    req: &Reconfigure,
    held: &crate::native::geometry::Intent,
    codec: crate::encode::Codec,
    takes: impl Fn(u32, u32) -> bool,
    live_reconfig: bool,
    too_soon: bool,
) -> Ask {
    let mode = req.mode;
    if req.exclude_codecs != 0 {
        return Ask::Codec(req.exclude_codecs);
    }
    if let Some(hdr) = req.hdr {
        return Ask::Hdr(hdr);
    }
    // Same bound as the handshake.
    let valid =
        crate::encode::validate_refresh(mode.refresh_hz).is_ok() && takes(mode.width, mode.height);
    if !live_reconfig {
        // Gamescope, a mirror, per-client-mode identity or a held display: the client scales.
        tracing::info!(
            ?mode,
            "mode switch rejected (backend cannot live-reconfigure)"
        );
        Ask::Refused
    } else if !valid {
        tracing::warn!(?mode, "mode switch rejected (invalid size or refresh rate)");
        Ask::Refused
    } else if too_soon {
        tracing::warn!(?mode, "mode switch rejected (rate-limited)");
        Ask::Refused
    } else {
        let asked = held.ask(mode, req.view, codec);
        tracing::info!(?mode, view = ?asked.view(), "mode switch accepted");
        Ask::Mode(asked)
    }
}

/// The pace of HDR asks to the stream thread: one per [`MIN_SWITCH_INTERVAL`]. An ask that
/// comes sooner is held until then, and a newer one replaces it, so the client's last wish
/// always runs. The client asks again only once an ask is answered, and takes a refusal as a
/// reason to dial again: a held ask is never refused.
#[derive(Default)]
pub(super) struct HdrTurn {
    /// When the last ask went to the stream thread.
    last: Option<std::time::Instant>,
    /// The ask held, and when it is due.
    held: Option<(bool, std::time::Instant)>,
}

impl HdrTurn {
    /// `hdr` asked at `now`: `Some` to hand on at once, `None` while it is held.
    fn ask(&mut self, hdr: bool, now: std::time::Instant) -> Option<bool> {
        let due = self.last.map_or(now, |t| t + MIN_SWITCH_INTERVAL);
        if due > now {
            self.held = Some((hdr, due));
            return None;
        }
        (self.held, self.last) = (None, Some(now));
        Some(hdr)
    }

    /// The held ask, once it is due at `now`.
    fn due(&mut self, now: std::time::Instant) -> Option<bool> {
        let (hdr, _) = self.held.filter(|&(_, at)| at <= now)?;
        (self.held, self.last) = (None, Some(now));
        Some(hdr)
    }

    /// When the held ask is due; `None` while none is held.
    pub(super) fn deadline(&self) -> Option<std::time::Instant> {
        self.held.map(|(_, at)| at)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::native::geometry::Intent;

    /// HDR asks reach the stream thread at most one per interval, and the last wish always
    /// does. A side that opens and closes within the interval asks SDR, then HDR: HDR runs.
    #[test]
    fn hdr_asks_keep_their_pace_and_the_last_wish() {
        enum Step {
            Ask(bool),
            Tick,
        }
        use Step::*;
        let ms = |n| std::time::Duration::from_millis(n);
        let gap = MIN_SWITCH_INTERVAL.as_millis() as u64;
        // At a time in ms, an ask or a tick, and what goes to the stream thread.
        type At = (u64, Step, Option<bool>);
        let rows: &[(&str, &[At])] = &[
            ("a first ask goes at once", &[(0, Ask(false), Some(false))]),
            (
                "two asks inside the limit end on the second's",
                &[
                    (0, Ask(false), Some(false)),
                    (100, Ask(true), None),
                    (gap - 1, Tick, None),
                    (gap, Tick, Some(true)),
                ],
            ),
            (
                "the newest held ask wins",
                &[
                    (0, Ask(false), Some(false)),
                    (100, Ask(true), None),
                    (200, Ask(false), None),
                    (gap, Tick, Some(false)),
                    (gap + 1, Tick, None),
                ],
            ),
            (
                "the limit holds after a held ask goes",
                &[
                    (0, Ask(true), Some(true)),
                    (100, Ask(false), None),
                    (gap, Tick, Some(false)),
                    (gap + 100, Ask(true), None),
                    (2 * gap - 1, Tick, None),
                    (2 * gap, Tick, Some(true)),
                ],
            ),
            (
                "an ask past the limit goes at once",
                &[(0, Ask(true), Some(true)), (gap, Ask(false), Some(false))],
            ),
        ];
        let t0 = std::time::Instant::now();
        for (name, steps) in rows {
            let mut turn = HdrTurn::default();
            for (at, step, want) in steps.iter() {
                let now = t0 + ms(*at);
                let got = match step {
                    Ask(hdr) => turn.ask(*hdr, now),
                    Tick => turn.due(now),
                };
                assert_eq!(got, *want, "{name} at {at} ms");
            }
            assert_eq!(turn.deadline(), None, "{name}: nothing left held");
        }
    }

    use crate::native::geometry::tests::asked;

    /// A mode and the view it is shown at, as the rows spell an intent.
    type ModeAsk = (punktfunk_core::Mode, Option<(u32, u32)>);

    /// [`ControlTask::on_reconfigure`]'s answer to `req` from a task that holds `held`: the ask
    /// it hands the stream thread (`None`: refused, or a codec ask), and what it holds after.
    /// `exact` is the session's exact-rate display, `live` its live reconfigure with no held join.
    pub(in crate::native) fn control_ask(
        req: Reconfigure,
        held: Intent,
        codec: crate::encode::Codec,
        exact: bool,
        live: bool,
    ) -> (Option<Intent>, Intent) {
        let req = Reconfigure {
            mode: crate::native::handshake::deliverable_rate(req.mode, exact),
            ..req
        };
        let takes = |w, h| crate::encode::validate_dimensions(codec, w, h).is_ok();
        match reconfigure_ask(&req, &held, codec, takes, live, false) {
            Ask::Mode(asked) => (Some(asked), asked),
            Ask::Codec(_) | Ask::Hdr(_) | Ask::Refused => (None, held),
        }
    }

    use crate::native::handshake::tests::mode;

    /// One `Reconfigure` against what the control task holds, and the ask it hands on.
    struct AskRow {
        name: &'static str,
        held: ModeAsk,
        req: Reconfigure,
        exact: bool,
        live: bool,
        handed: Option<ModeAsk>,
        held_after: ModeAsk,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn ask_rows() -> Vec<AskRow> {
        use crate::native::tests::Verdict::Wanted;
        let (hd, uhd) = (mode(1920, 1080, 60), mode(3840, 2160, 60));
        let viewed = (uhd, Some((1920, 1080)));
        let req = |mode, view| Reconfigure {
            mode,
            exclude_codecs: 0,
            view,
            ..Default::default()
        };
        let row = |name, held, req, (exact, live), handed, held_after, verdict| AskRow {
            name, held, req, exact, live, handed, held_after, verdict,
        };
        let on = (false, true);
        let uhd120 = mode(3840, 2160, 120);
        let exact = punktfunk_core::Mode::exact(3840, 2160, 59_940);
        vec![
            row("a rate pick at the live size keeps the view in force", viewed,
                req(uhd120, None), on, Some((uhd120, Some((1920, 1080)))),
                (uhd120, Some((1920, 1080))), Wanted),
            row("another size with no view clears it", viewed, req(mode(2560, 1440, 60), None),
                on, Some((mode(2560, 1440, 60), None)), (mode(2560, 1440, 60), None), Wanted),
            row("a view of its own replaces it", viewed, req(uhd, Some((1280, 720))), on,
                Some((uhd, Some((1280, 720)))), (uhd, Some((1280, 720))), Wanted),
            row("a view the mode's size clears it", viewed, req(uhd, Some((3840, 2160))), on,
                Some((uhd, None)), (uhd, None), Wanted),
            row("a view larger than the mode clears it", viewed, req(hd, Some((2560, 1440))), on,
                Some((hd, None)), (hd, None), Wanted),
            row("a fraction on a whole-hertz display asks the whole rate", viewed, req(exact, None),
                on, Some((uhd, Some((1920, 1080)))), (uhd, Some((1920, 1080))), Wanted),
            row("a fraction where the display runs one stays", viewed, req(exact, None),
                (true, true), Some((exact, Some((1920, 1080)))), (exact, Some((1920, 1080))),
                Wanted),
            row("no live reconfigure (a fixed gamescope, a mirror, a held join): refused, nothing held \
                 moves", viewed, req(uhd120, None), (false, false), None, viewed, Wanted),
            row("a size no encoder takes: refused", viewed, req(mode(3841, 2160, 60), None), on,
                None, viewed, Wanted),
            row("a codec ask hands no mode on", viewed, Reconfigure {
                    exclude_codecs: punktfunk_core::quic::CODEC_HEVC, ..req(uhd, None) },
                on, None, viewed, Wanted),
            row("an HDR ask hands no mode on", viewed, Reconfigure {
                    hdr: Some(false), ..req(uhd, None) },
                on, None, viewed, Wanted),
            row("after a framed resize on a shared display was corrected, a rate pick at the \
                 told size keeps the told view", (hd, Some((1280, 720))),
                req(mode(1920, 1080, 120), None), on,
                Some((mode(1920, 1080, 120), Some((1280, 720)))),
                (mode(1920, 1080, 120), Some((1280, 720))), Wanted),
        ]
    }

    /// What a control ask hands the stream thread, and the mode and view the task holds after.
    #[test]
    fn geometry_rows() {
        let pair = |i: Intent| (i.mode(), i.view());
        for r in ask_rows() {
            let held = asked(r.held.0, r.held.1);
            let got = control_ask(r.req, held, crate::encode::Codec::H265, r.exact, r.live);
            assert_eq!(
                (got.0.map(pair), pair(got.1)),
                (r.handed, r.held_after),
                "{} ({:?})",
                r.name,
                r.verdict
            );
        }
    }

    /// A rate pick keeps the view in force; a new size, or a view of its own, does not.
    #[test]
    fn a_rate_pick_keeps_the_view() {
        let mode = |width, height, refresh_hz| punktfunk_core::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        };
        let (live, kept) = (mode(3840, 2160, 60), Some((1920, 1080)));
        let held = asked(live, kept);
        let view_of = |m, view| held.ask(m, view, crate::encode::Codec::H265).view();
        assert_eq!(view_of(mode(3840, 2160, 120), None), kept);
        assert_eq!(view_of(mode(2560, 1440, 60), None), None);
        let own = Some((1280, 720));
        assert_eq!(view_of(live, own), own);
        let cleared = view_of(live, Some((3840, 2160)));
        assert_eq!(cleared, None, "a view the mode's size keeps none of it");
    }

    /// A mode ask hands on its view only while its mode can be scaled to it; a codec or HDR ask
    /// leaves the mode and view alone; a refused switch hands nothing on.
    #[test]
    fn a_reconfigure_hands_on_the_view_it_keeps() {
        use crate::encode::Codec::H265;
        let mode = punktfunk_core::Mode {
            width: 2048,
            height: 1152,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let req = |view, exclude_codecs| Reconfigure {
            mode,
            exclude_codecs,
            view,
            ..Default::default()
        };
        let held = asked(mode, None);
        let takes = |w, h| crate::encode::validate_dimensions(H265, w, h).is_ok();
        let ask = |req: Reconfigure| reconfigure_ask(&req, &held, H265, takes, true, false);
        assert_eq!(
            ask(req(Some((1366, 768)), 0)),
            Ask::Mode(asked(mode, Some((1366, 768))))
        );
        for dropped in [(2048, 1152), (2560, 1440), (1366, 1440)] {
            let got = ask(req(Some(dropped), 0));
            assert_eq!(got, Ask::Mode(asked(mode, None)), "{dropped:?}");
        }
        let hevc = punktfunk_core::quic::CODEC_HEVC;
        assert_eq!(ask(req(Some((1366, 768)), hevc)), Ask::Codec(hevc));
        for hdr in [false, true] {
            let hdr_ask = Reconfigure {
                hdr: Some(hdr),
                ..req(Some((1366, 768)), 0)
            };
            assert_eq!(ask(hdr_ask), Ask::Hdr(hdr));
        }
        let viewed = req(Some((1366, 768)), 0);
        let refused = |live, too_soon, r: &Reconfigure| {
            reconfigure_ask(r, &held, H265, takes, live, too_soon) == Ask::Refused
        };
        assert!(refused(false, false, &viewed), "no live reconfigure");
        assert!(refused(true, true, &viewed), "too soon");
        let odd = Reconfigure {
            mode: punktfunk_core::Mode {
                width: 2047,
                ..mode
            },
            ..viewed
        };
        assert!(refused(true, false, &odd), "a mode that cannot land");
    }

    /// A resize meets the encoder's own limit, which can lie below the codec's.
    #[test]
    fn a_resize_past_the_encoders_limit_is_refused() {
        use crate::encode::{validate_dimensions, Codec::H265};
        let held = asked(mode(1920, 1080, 60), None);
        let takes = |w, h| w <= 4096 && h <= 2304;
        let to = |w, h| {
            let req = Reconfigure {
                mode: mode(w, h, 60),
                ..Default::default()
            };
            reconfigure_ask(&req, &held, H265, takes, true, false)
        };
        assert!(validate_dimensions(H265, 5120, 1440).is_ok());
        assert_eq!(to(5120, 1440), Ask::Refused);
        assert_eq!(to(3840, 2160), Ask::Mode(asked(mode(3840, 2160, 60), None)));
    }

    /// The host reads a frame type exactly when the frame table's reader column names the host.
    /// The sources are every host file that reads a frame, and the core files that read one for it.
    #[test]
    fn the_host_reads_what_the_frame_table_says() {
        use punktfunk_core::quic::v2::registry::{frames_read_in, Reader, FRAMES};
        let sources = [
            include_str!("inbound.rs"),
            include_str!("../../native.rs"),
            include_str!("../handshake.rs"),
            include_str!("../pad_session.rs"),
            include_str!("../pairing.rs"),
            include_str!("../../webtransport/session.rs"),
            include_str!("../../../../pf-clipboard/src/host/session.rs"),
            include_str!("../../../../pf-clipboard/src/receive.rs"),
            include_str!("../../../../../core/punktfunk-core/src/quic/v2/io.rs"),
            include_str!("../../../../../core/punktfunk-core/src/quic/clipstream.rs"),
            include_str!("../../../../../core/punktfunk-core/src/copied.rs"),
        ];
        let read: Vec<u64> = sources.iter().flat_map(|s| frames_read_in(s)).collect();
        for &(name, ty, _, reader) in FRAMES {
            let host = matches!(reader, Reader::Host | Reader::Both);
            assert_eq!(
                read.contains(&ty),
                host,
                "{name}: the table says {reader:?}"
            );
        }
    }
}
