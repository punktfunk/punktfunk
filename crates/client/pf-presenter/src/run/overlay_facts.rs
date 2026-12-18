//! Everything the console overlay reads in a pass, gathered once: the stream's chrome and
//! notices, the pads, the ring's facts, the window's size and scale.
//!
//! `overlay_tick` gathers while a console exists and hands [`OverlayFacts::ctx`] to
//! `Overlay::frame` once. The gather keeps the mute notices' clocks. The stream's chrome,
//! notices, held places and ring show once it is connected. The pads are gathered only while
//! the console or a map shows and the ring's facts only while the ring does: nothing else
//! reads them.

use super::shell::{capture_hint, overlay_scale};
use super::stream::ring_facts;
use super::*;
use pf_client_core::gamepad::PadInfo;
use punktfunk_core::hud::HudCorner;

/// What `Overlay::frame` reads of one side this pass, owned or borrowed from its stream.
pub(super) struct OverlayFacts<'s> {
    side: SideId,
    part: Rect,
    width: u32,
    height: u32,
    ten_bit: bool,
    scale: f32,
    ui_scale: f32,
    game_mode: Option<f32>,
    stats: Option<&'s [HudLine]>,
    stats_corner: HudCorner,
    stats_scale: f32,
    exit_hint: bool,
    hint: Option<std::rc::Rc<str>>,
    access: Option<String>,
    notice: Option<&'s str>,
    mic_notice: Option<bool>,
    audio_mute: Option<&'static str>,
    held: Vec<(u8, u32)>,
    resizing: bool,
    pad: Option<PadInfo>,
    pads: Vec<PadInfo>,
    ring: Option<RingFacts>,
    native: Mode,
    shortcuts: std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
}

impl OverlayFacts<'_> {
    /// The overlay's frame context over these facts.
    pub(super) fn ctx(&self) -> FrameCtx<'_> {
        FrameCtx {
            side: self.side,
            part: self.part,
            width: self.width,
            height: self.height,
            ten_bit: self.ten_bit,
            scale: self.scale,
            ui_scale: self.ui_scale,
            game_mode: self.game_mode,
            stats: self.stats,
            stats_corner: self.stats_corner,
            stats_scale: self.stats_scale,
            exit_hint: self.exit_hint,
            hint: self.hint.as_deref(),
            access: self.access.as_deref(),
            notice: self.notice,
            mic_notice: self.mic_notice,
            audio_mute: self.audio_mute,
            held: &self.held,
            resizing: self.resizing,
            pad: self.pad.as_ref().map(|p| p.name.as_str()),
            pad_pref: self.pad.as_ref().map(|p| p.pref),
            pads: &self.pads,
            ring: self.ring.as_ref(),
            native: self.native,
            shortcuts: &self.shortcuts,
        }
    }
}

impl Shell {
    /// The console's facts for `side` in `part` of the window this pass, read once; the
    /// side's mute notice clocks move here.
    pub(super) fn overlay_facts<'s>(&mut self, side: &'s mut Side, part: Rect) -> OverlayFacts<'s> {
        let stream = side.stream.as_ref();
        let (width, height) = self.window.size_in_pixels();
        let live = stream.filter(|st| st.connector.is_some());
        let chrome = stream.is_some_and(|st| st.chosen.stats != StatsVerbosity::Off);
        let pad = self.gamepad.active();
        let overlay = self.overlay.as_deref();
        // A map names the controllers too, over a console or a stream.
        let console_visible = overlay.is_some_and(|o| {
            o.console_visible(side.id) || o.map_open(side.id).is_some() || o.compact_for().is_some()
        });
        let ring_visible = overlay.is_some_and(|o| o.ring_visible(side.id));
        // Read live from the session's control rather than mirrored into StreamState: the
        // pump knows whether an uplink exists, and a copy would go stale at session end.
        let mic_muted = stream.is_some_and(|st| st.handle.mic.muted());
        // A switch inside a stream starts the notice's clock. A stream ending muted is not
        // the player unmuting, so that edge clears it instead.
        if mic_muted != side.mic_muted_seen {
            side.mic_muted_seen = mic_muted;
            side.mic_muted_at = stream.is_some().then(Instant::now);
        }
        // The badge clears itself once a local mute has been read; the mask's clock lives
        // here because only the frame loop knows when it last moved.
        let audio_mute = live.and_then(|st| st.connector.as_ref()).and_then(|c| {
            let mask = c.audio_mute();
            if mask != side.audio_mute_seen {
                side.audio_mute_seen = mask;
                side.audio_mute_at = Instant::now();
            }
            punktfunk_core::client::audio_mute_notice(mask, side.audio_mute_at.elapsed())
        });
        OverlayFacts {
            side: side.id,
            part,
            width,
            height,
            ten_bit: self.presenter.ten_bit(),
            // Re-read per frame: a drag to a monitor of another scale changes it.
            scale: overlay_scale(
                self.game_mode.map_or(self.window.display_scale(), |_| 1.0),
                self.osd_scale_pref,
            ),
            ui_scale: stream.map_or(1.0, |st| st.params.ui_scale),
            game_mode: self.game_mode,
            stats: live
                .filter(|st| chrome && !st.osd.is_empty())
                .map(|st| st.osd.as_slice()),
            stats_corner: stream.map_or(HudCorner::TopLeft, |st| st.params.stats_corner),
            stats_scale: stream.map_or(1.0, |st| st.params.stats_scale),
            exit_hint: stream.is_some_and(|st| st.params.exit_hint),
            // No "click to capture" over a session with nothing to capture for, or while
            // another window has focus: the hint returns with the focus.
            hint: live
                .and_then(|st| st.capture.as_ref())
                .filter(|cap| !cap.captured() && cap.can_capture() && !self.focus_lost)
                .map(|_| {
                    let keys = &side.shortcuts;
                    self.cached_capture_hint(&mut side.capture_hint, keys, pad.is_some())
                }),
            // A pill that never goes away is chrome, so it rides the stats tier. `None` for a
            // full-control permanent session.
            access: live
                .filter(|_| chrome)
                .and_then(|st| st.access.chip_text(Instant::now())),
            notice: live.and_then(|st| st.session_notice.as_ref().map(|(n, _)| n.as_str())),
            mic_notice: side
                .mic_muted_at
                .and_then(|at| punktfunk_core::client::mic_mute_notice(mic_muted, at.elapsed())),
            audio_mute,
            held: live.map_or_else(Vec::new, |_| self.gamepad.held(side.id)),
            resizing: live.is_some_and(|st| st.resize_overlay.active()),
            pad,
            pads: if console_visible {
                self.gamepad.pads()
            } else {
                Vec::new()
            },
            ring: live.filter(|_| ring_visible).map(|st| {
                ring_facts(
                    st,
                    &self.opts,
                    mic_muted,
                    side.ring_opener,
                    self.gamepad.kind_override(side.id),
                )
            }),
            native: self.native,
            shortcuts: side.shortcuts.clone(),
        }
    }

    /// [`capture_hint`] over the side's `shortcuts` from `cache`, built again only when the
    /// pad's presence or the shortcuts change. The language is set once, when the console is
    /// built.
    fn cached_capture_hint(
        &self,
        cache: &mut Option<(
            bool,
            std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
            std::rc::Rc<str>,
        )>,
        shortcuts: &std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
        pad: bool,
    ) -> std::rc::Rc<str> {
        match cache {
            Some((was_pad, keys, text))
                if *was_pad == pad && std::rc::Rc::ptr_eq(keys, shortcuts) =>
            {
                text.clone()
            }
            _ => {
                let text: std::rc::Rc<str> = capture_hint(pad, shortcuts).into();
                *cache = Some((pad, shortcuts.clone(), text.clone()));
                text
            }
        }
    }
}
