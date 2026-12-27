//! The pointer on the stream: forwarded to a client that draws it, or handed to the encoder
//! blend as a host composite; on Linux, the seat-pointer park that keeps it on the streamed
//! output at all.

use super::state::StreamState;
use super::*;

/// `(gamescope_composite, metadata_composite)` for the live compositor. Shared by bring-up and
/// mid-stream retarget so they cannot drift. `gamescope` is the live compositor, not the original.
pub(super) fn composite_plan(
    plan: &crate::session_plan::SessionPlan,
    has_cursor_channel: bool,
    gamescope: bool,
) -> (bool, bool) {
    (
        plan.gamescope_cursor && !has_cursor_channel,
        !has_cursor_channel && plan.cursor_blend && !gamescope,
    )
}

/// Settle the cursor plan against the portal's negotiated mode. Shared by bring-up and capture-loss
/// rebuild so the two cannot drift.
///
/// Returns whether "no cursor overlay" still means the pointer is off the streamed output, and
/// clears `metadata_composite` when the negotiated mode makes it a fiction. A negotiated
/// `Hidden` or `Embedded` (pointer burnt into the frames) never sends `SPA_META_Cursor`, so a
/// metadata composite can never be fed and "no overlay" is not a park signal. `None` (KWin,
/// Mutter, gamescope, Windows) leaves both answers alone.
///
/// Does not undo [`SessionPlan::cursor_blend`]: blend is resolved before `create`.
#[cfg(target_os = "linux")]
pub(super) fn settle_portal_cursor(
    vd: &dyn crate::vdisplay::VirtualDisplay,
    metadata_composite: &mut bool,
) -> bool {
    let Some(negotiated) = vd.last_portal_cursor_mode() else {
        return true;
    };
    if negotiated.delivers_metadata() {
        return true;
    }
    if *metadata_composite {
        *metadata_composite = false;
        tracing::info!(
            negotiated = negotiated.name(),
            "the portal negotiated a cursor mode that carries no cursor metadata — dropping the \
             host composite; the pointer in this stream is the compositor's own, burnt into the \
             frames"
        );
    }
    false
}

/// Park the seat pointer at the streamed surface's centre, through the same injection path
/// client input takes.
///
/// A fresh virtual output leaves the seat wherever it last was. A relative-only client never
/// moves it onto the streamed output, so input lands on the wrong monitor and Mutter 50
/// suppresses `SPA_META_Cursor` while the pointer is off the recorded view. Retry only for
/// relative-only clients: a desktop-model client's own `MouseMoveAbs` is the retry, and a
/// synthetic one fights it.
#[cfg(target_os = "linux")]
fn park_pointer(
    input_tx: &std::sync::mpsc::SyncSender<super::super::input::ClientInput>,
    w: u32,
    h: u32,
) {
    let ev = punktfunk_core::input::InputEvent {
        kind: punktfunk_core::input::InputKind::MouseMoveAbs,
        _pad: [0; 3],
        code: 0,
        x: (w / 2) as i32,
        y: (h / 2) as i32,
        flags: (w << 16) | (h & 0xffff),
    };
    // Best-effort: never block the stream loop behind a full input backlog.
    if input_tx
        .try_send(super::super::input::ClientInput::Event(ev))
        .is_ok()
    {
        tracing::info!(
            w,
            h,
            "parked the seat pointer at the streamed surface's centre"
        );
    }
}

/// Which host-composite outcomes have been logged; each is said once per session.
#[derive(Default)]
#[cfg_attr(windows, allow(dead_code, reason = "Windows never composites"))]
pub(super) struct CompositeLog {
    pub(super) saw_overlay: bool,
    pub(super) saw_none: bool,
}

/// A relative-only session retries: the first park can hit a cold EIS whose devices have not
/// resumed. One park for a client that steers absolutely — more is a yank to centre.
#[cfg(target_os = "linux")]
const PARK_ATTEMPTS_MAX: u32 = 10;

/// Whether a due park fires. While the composite is `starved` the capture has never seen the
/// pointer on the output, so the player's moves land on another monitor and a park brings it
/// back. Otherwise only the first `unconditional` attempts, and none once the player
/// `steered`: that park is a yank back to centre.
#[cfg(target_os = "linux")]
fn park_due(attempts: u32, unconditional: u32, starved: bool, steered: bool) -> bool {
    starved || (attempts < unconditional && !steered)
}

impl StreamState {
    /// Re-derive the cursor plan for compositor `c` on `route` before the next pipeline is built
    /// from it: whether the pointer is forwarded, to a client that follows its session's
    /// capabilities, then blend, gamescope reader and both composite flags. Returns whether the
    /// display asks for a metadata cursor ([`crate::vdisplay::VirtualDisplay::set_hw_cursor`]).
    /// Shared by the capture-loss retarget and the session switch so neither keeps the old
    /// compositor's plan. A session whose encoder drew no pointer has it painted in instead:
    /// no metadata, no blend, and no cursor channel for a client that can be told so.
    pub(super) fn retarget_cursor_plan(
        &mut self,
        c: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
    ) -> bool {
        let mirrors = self.display.vd.kind().mirrors();
        let captured = crate::vdisplay::GamescopeRoute::captured(route, mirrors);
        let route = captured.as_ref();
        let terms = &self.facts.terms;
        let painted = self.display.pointer_painted && c.pointer().carries_metadata();
        // Only a Linux box moves a stream to another compositor.
        if cfg!(target_os = "linux") && terms.follows_caps {
            self.plan.cursor_forward = !painted
                && super::super::handshake::cursor_forward(
                    terms.hello.client_caps,
                    Some(c),
                    self.plan.codec,
                    self.plan.bit_depth,
                    self.plan.hdr,
                    self.display.tenure.shares_capture(),
                    &terms.encoder,
                );
        }
        self.plan.cursor_blend = !painted
            && crate::session_plan::cursor_blend_for(
                self.plan.cursor_forward,
                c,
                self.plan.codec,
                self.plan.bit_depth,
                self.plan.hdr,
                route,
                &terms.encoder,
            );
        self.plan.gamescope_cursor =
            crate::session_plan::gamescope_cursor_for(c.pointer().has_own_seat(), route);
        self.plan.sdr10_native = crate::session_plan::sdr10_native_for(&self.plan, c, route);
        (
            self.display.gamescope_composite,
            self.display.metadata_composite,
        ) = composite_plan(
            &self.plan,
            self.plan.cursor_forward,
            !c.pointer().carries_metadata(),
        );
        !painted && (self.plan.cursor_forward || self.display.metadata_composite)
    }

    /// Whether the host has to draw a pointer the running encoder can't: the display sends it
    /// beside the picture for a blend the plan predicted. Not so while a client draws it, nor
    /// where the portal painted it in after all.
    #[cfg(target_os = "linux")]
    pub(super) fn pointer_undrawn(&self) -> bool {
        let d = &self.display;
        let host_draws = match d.cursor_fwd {
            Some(_) => {
                d.no_overlay_means_off_output
                    && !self.shared.cursor_client_draws.load(Ordering::Relaxed)
            }
            None => d.metadata_composite,
        };
        host_draws
            && self.plan.cursor_blend
            && !d.pointer_painted
            && d.compositor.pointer().carries_metadata()
            && !self.live.enc.caps().blends_cursor
    }

    /// Have the compositor paint the pointer into the picture once the encoder says it draws
    /// none. Read every tick: an encoder can lose its blend with its first frame or later, and a
    /// client can hand the pointer back at any time. Asked once a session.
    #[cfg(target_os = "linux")]
    pub(super) fn on_undrawn_pointer(&mut self) {
        if !self.pointer_undrawn() {
            return;
        }
        match self.rebuild(super::rebuild_plan::RebuildAsk::Pointer) {
            Ok(super::rebuild::Rebuilt::Kept(e)) | Err(e) => tracing::warn!(
                error = %format!("{e:#}"),
                "the pointer stays out of the picture — the display that paints it did not come up"
            ),
            Ok(_) => tracing::info!("the compositor paints the pointer into the picture"),
        }
    }

    /// Forward the pointer exactly while the plan that runs says so. A session that starts to
    /// forward composites the pointer until its client says it draws it, so the picture holds
    /// one throughout.
    pub(super) fn settle_forwarder(&mut self) {
        let forwards = self.plan.cursor_forward;
        if forwards == self.display.cursor_fwd.is_some() {
            return;
        }
        (self.shared.frame_map.pointer_hidden).store(false, Ordering::Relaxed);
        if forwards {
            self.shared
                .cursor_client_draws
                .store(false, Ordering::Relaxed);
            self.display.cursor_client_drew = false;
        }
        self.display.cursor_fwd = forwards.then(super::super::cursor_fwd::CursorForwarder::new);
        tracing::info!(forwards, "cursor channel follows the compositor");
    }

    /// Route this tick's cursor: forward it when the client draws, else put the live overlay on
    /// the frame for the encoder blend. The capturer hears which
    /// ([`pf_capture::CursorSource::set_forward`]). An invisible cursor never reaches the encoder.
    pub(super) fn tick_cursor(&mut self) {
        if self.display.cursor_fwd.is_some() {
            let client_draws = self.shared.cursor_client_draws.load(Ordering::Relaxed);
            if let Some(c) = self.live.capturer.cursor() {
                c.set_forward(client_draws);
            }
            if client_draws != self.display.cursor_client_drew {
                self.display.cursor_client_drew = client_draws;
                tracing::info!(
                    client_draws,
                    "cursor render mode flipped ({})",
                    if client_draws {
                        "client draws — exclude + forward"
                    } else {
                        "host composites"
                    }
                );
                #[cfg(target_os = "linux")]
                if !client_draws {
                    self.display.park_attempts = 0;
                    self.display.next_park_at = std::time::Instant::now();
                }
            }
            if client_draws {
                self.forward_pointer();
                self.live.frame.cursor = None;
            } else {
                (self.shared.frame_map.pointer_hidden).store(false, Ordering::Relaxed);
                #[cfg(not(target_os = "windows"))]
                self.composite_live_cursor(
                    "host-composite active but the capture has no live cursor overlay (no \
                     SPA_META_Cursor bitmap) — nothing for the encoder blend to draw; the \
                     pointer, if any, is the compositor's own",
                );
            }
        } else if self.display.gamescope_composite || self.display.metadata_composite {
            #[cfg(not(target_os = "windows"))]
            {
                if let Some(c) = self.live.capturer.cursor() {
                    c.set_forward(false);
                }
                self.composite_live_cursor(
                    "host-composite active but the capture has no live cursor overlay yet (no \
                     SPA_META_Cursor bitmap) — the stream is cursorless until one arrives",
                );
            }
        }
        if self.live.frame.cursor.as_ref().is_some_and(|c| !c.visible) {
            self.live.frame.cursor = None;
        }
    }

    /// Send a client that draws the pointer its live place, and tell the input thread whether an
    /// app hides it: each tick, and on a move between ticks
    /// ([`crate::send_pacing::Waited::Pointer`]).
    pub(super) fn forward_pointer(&mut self) {
        let Some(fwd) = self.display.cursor_fwd.as_mut() else {
            return;
        };
        if !self.display.cursor_client_drew {
            return;
        }
        let live = self.live.capturer.cursor().and_then(|c| c.overlay());
        let overlay = live.as_ref().or(self.live.frame.cursor.as_ref());
        let map = &self.shared.frame_map;
        (map.pointer_hidden).store(overlay.is_some_and(|o| !o.visible), Ordering::Relaxed);
        let reframe = *map.framing();
        fwd.tick(
            overlay,
            &reframe,
            &self.facts.conn,
            &self.ends.cursor_shape_tx,
        );
    }

    /// Hand the capture's live overlay to the encoder blend. Each of the two outcomes is logged once.
    #[cfg(not(target_os = "windows"))]
    fn composite_live_cursor(&mut self, none_msg: &'static str) {
        match self.live.capturer.cursor().and_then(|c| c.overlay()) {
            Some(live) => {
                if !self.diag.composite_log.saw_overlay {
                    self.diag.composite_log.saw_overlay = true;
                    tracing::info!(
                        x = live.x,
                        y = live.y,
                        w = live.w,
                        h = live.h,
                        visible = live.visible,
                        "host-composite: first live cursor overlay handed to the encoder blend"
                    );
                }
                self.live.frame.cursor = Some(live);
            }
            None => {
                if !self.diag.composite_log.saw_none {
                    self.diag.composite_log.saw_none = true;
                    tracing::info!("{none_msg}");
                }
            }
        }
    }

    /// The park schedule (see [`park_pointer`] and [`park_due`]): per (re)built display,
    /// re-armed by the capture-model flip. A move the client sent since the display's first
    /// frame means the player steers; the flip does not reset that.
    #[cfg(target_os = "linux")]
    pub(super) fn park_seat_pointer(&mut self) {
        if self.display.compositor.pointer().has_own_seat()
            || self.display.park_attempts >= PARK_ATTEMPTS_MAX
            || std::time::Instant::now() < self.display.next_park_at
        {
            return;
        }
        let client_steers = self.display.cursor_fwd.is_some()
            && self.shared.cursor_client_draws.load(Ordering::Relaxed);
        let unconditional = if client_steers { 1 } else { 2 };
        // Without a planned blend the pointer is in the picture, and no overlay is ever due.
        let composite_starved = self.plan.cursor_blend
            && ((self.display.cursor_fwd.is_some() && !client_steers)
                || self.display.metadata_composite)
            && self
                .live
                .capturer
                .cursor()
                .and_then(|c| c.overlay())
                .is_none()
            && self.display.no_overlay_means_off_output;
        let steered =
            self.facts.counters.pointer_moves.load(Ordering::Relaxed) != self.display.moves_at_arm;
        if park_due(
            self.display.park_attempts,
            unconditional,
            composite_starved,
            steered,
        ) {
            park_pointer(
                &self.ends.input_tx,
                self.live.frame.width,
                self.live.frame.height,
            );
            self.display.park_attempts += 1;
            self.display.next_park_at =
                std::time::Instant::now() + std::time::Duration::from_secs(1);
        } else {
            self.display.park_attempts = PARK_ATTEMPTS_MAX;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The input thread hears of a hide while the client draws the pointer, and only then: a
    /// host that composites reads no hide, and a stale one would turn positions into motion.
    #[test]
    fn the_input_thread_hears_of_a_hidden_pointer() {
        let mut f = super::super::swap::tests::fake();
        f.st.display.cursor_fwd = Some(crate::native::cursor_fwd::CursorForwarder::new());
        for (visible, client_draws, hidden) in [
            (true, true, false),
            (false, true, true),
            (false, false, false),
        ] {
            let overlay = pf_frame::CursorOverlay {
                x: 4,
                y: 4,
                w: 1,
                h: 1,
                rgba: Arc::new(vec![255; 4]),
                serial: 1,
                hot_x: 0,
                hot_y: 0,
                visible,
            };
            f.st.live.capturer = Box::new(pf_capture::FakeCapturer {
                cursor: Some(pf_capture::FakeCursor {
                    overlay: Some(overlay),
                    ..Default::default()
                }),
                ..Default::default()
            });
            (f.st.shared.cursor_client_draws).store(client_draws, Ordering::Relaxed);
            f.st.tick_cursor();
            let heard = &f.st.shared.frame_map.pointer_hidden;
            assert_eq!(
                heard.load(Ordering::Relaxed),
                hidden,
                "{visible} {client_draws}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_players_own_move_ends_the_unconditional_parks() {
        assert!(park_due(0, 2, false, false), "a display's first park");
        assert!(park_due(1, 2, false, false), "the retry for a cold EIS");
        assert!(
            !park_due(1, 2, false, true),
            "the retry would yank a steered pointer"
        );
        assert!(
            !park_due(0, 2, false, true),
            "a mode flip after the player steered"
        );
        assert!(
            park_due(1, 2, true, true),
            "the capture never saw the pointer: the moves land off the stream"
        );
        assert!(!park_due(2, 2, false, false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_embedded_portal_voids_both_the_composite_and_the_starvation_signal() {
        struct Fake(Option<pf_vdisplay::PortalCursorMode>);
        impl crate::vdisplay::VirtualDisplay for Fake {
            fn kind(&self) -> crate::vdisplay::DisplayKind {
                crate::vdisplay::DisplayKind::Own(crate::vdisplay::Compositor::Hyprland)
            }
            fn create(
                &mut self,
                _screen: &pf_vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                anyhow::bail!("this test never creates a display")
            }
            fn last_portal_cursor_mode(&self) -> Option<pf_vdisplay::PortalCursorMode> {
                self.0
            }
        }

        let mut composite = true;
        assert!(!settle_portal_cursor(
            &Fake(Some(pf_vdisplay::PortalCursorMode::Embedded)),
            &mut composite
        ));
        assert!(!composite, "the composite can never be fed — drop it");

        let mut composite = true;
        assert!(!settle_portal_cursor(
            &Fake(Some(pf_vdisplay::PortalCursorMode::Hidden)),
            &mut composite
        ));
        assert!(!composite);

        let mut composite = true;
        assert!(settle_portal_cursor(
            &Fake(Some(pf_vdisplay::PortalCursorMode::Metadata)),
            &mut composite
        ));
        assert!(composite);
    }
}
