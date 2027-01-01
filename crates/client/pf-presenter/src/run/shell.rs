//! The window, presenter, overlay and pads the run loop owns.

use super::*;
use pf_client_core::overlay_actions::SlotId;
use pf_client_core::shortcuts::{Action, Device, Shortcuts};

impl Shell {
    /// SDL, the window and its presenter, the pads' service and the shortcuts: what a stream
    /// needs to dial. [`Self::finish_open`] builds the rest while the dial runs.
    pub(super) fn open(opts: SessionOpts, pads: Pads, browse: bool) -> Result<Shell> {
        // Before any window exists: unpackaged runs adopt the shell's AppUserModelID so
        // shell⇄session windows group as one taskbar app (MSIX identity wins).
        #[cfg(windows)]
        {
            crate::win32::set_app_user_model_id();
            crate::win32::disable_vblank_virtualization();
        }
        // This thread presents and forwards input; a late wake is a missed refresh.
        pf_client_core::audio_rt::boost_and_log("presenter");
        sdl3::hint::set("SDL_JOYSTICK_THREAD", "1");
        // Hold Valve HIDAPI off before SDL_Init: the Deck driver clears digital mappings
        // at enumeration. A hint set after `sdl.gamepad()` only detaches a driver that
        // already killed the trackpad-mouse. They are still enabled for an attached session.
        pf_client_core::gamepad::preinit_disable_valve_hidapi();
        // Touch is forwarded as real touch below. Left on, SDL's mouse-from-touch synthesis
        // warps a synthetic mouse; under relative lock that is a large positive delta that
        // walks the host cursor into the corner.
        sdl3::hint::set("SDL_TOUCH_MOUSE_EVENTS", "0");
        // The keyboard grab exists only while shortcut capture is on, and then Alt+Tab
        // belongs to the host. SDL's default minimizes a grabbed fullscreen window on it.
        sdl3::hint::set("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
        // The console draws an input method's text in progress in its field. Unclaimed,
        // Windows, XIM, IBus and Fcitx draw it in a window of their own and send none.
        sdl3::hint::set("SDL_IME_IMPLEMENTED_UI", "composition");
        // Wayland `app_id` and X11 WM_CLASS name the desktop entry a task manager groups and
        // pins this window under. The console has its own entry, so it carries that one's id.
        let app_id = if browse {
            "io.unom.punktfunk.console"
        } else {
            "io.unom.punktfunk"
        };
        sdl3::hint::set("SDL_APP_ID", app_id);
        // SDL picks XWayland where the compositor lacks `fifo-v1` (KWin before 6.4, Mutter
        // before 48); the native lane and colour management need the Wayland surface. SDL
        // refuses the hint when the environment names a driver. Gamescope's socket is left to
        // SDL. Another compositor's inside gamescope, where the session's restart failed, never is.
        #[cfg(target_os = "linux")]
        if let Some(name) = pf_client_core::gamescope::foreign() {
            let handed = pf_client_core::gamescope::runtime_path(&name)
                .is_some_and(|socket| crate::wl_side::hand_sdl_display(&socket));
            let driver = if handed { "wayland" } else { "x11" };
            sdl3::hint::set("SDL_VIDEO_DRIVER", driver);
            tracing::info!(
                driver,
                "SDL moved to gamescope's display (WAYLAND_DISPLAY names another compositor)"
            );
        } else if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && !pf_client_core::gamescope::under_gamescope()
            && sdl3::hint::set("SDL_VIDEO_DRIVER", "wayland")
        {
            tracing::info!("SDL kept on Wayland (WAYLAND_DISPLAY is set)");
        }
        let knobs = crate::knobs::read();
        // `drm_card` → SDL's KMSDRM device index. SDL takes the first card it can open,
        // often the wrong one on a multi-GPU box. Detecting "already mastered" needs the
        // ioctl that taking master is, so this stays an explicit operator choice.
        if let Some(card) = knobs.drm_card.as_deref() {
            if card.chars().all(|c| c.is_ascii_digit()) && !card.is_empty() {
                tracing::info!(
                    card,
                    "PUNKTFUNK_DRM_CARD: pinning SDL's KMSDRM device index"
                );
                sdl3::hint::set("SDL_KMSDRM_DEVICE_INDEX", card);
            } else {
                tracing::warn!(
                    card,
                    "PUNKTFUNK_DRM_CARD must be a card number such as 0 — ignoring"
                );
            }
        }
        let backend = crate::backend::choose(&knobs, browse);
        let sdl = sdl3::init().context("SDL init")?;
        let video = sdl.video().context("SDL video")?;
        let events = sdl.event().context("SDL events")?;
        events
            .register_custom_event::<FrameWake>()
            .map_err(|e| anyhow::anyhow!("register FrameWake event: {e}"))?;
        let window = {
            // Match-window: open at the persisted last size so the first connect's mode
            // matches the glass. 1280×720 is the fallback; a single stream then takes its
            // own size (`size_to_stream`).
            let (ww, wh) = opts.window_size.unwrap_or((1280, 720));
            let mut b = video.window(&opts.window_title, ww.max(320), wh.max(200));
            match opts.window_pos {
                Some((x, y)) => b.position(x, y),
                None => b.position_centered(),
            };
            // HIGH_PIXEL_DENSITY: backbuffer in the panel's real pixels. Without it SDL 3.4
            // leaves a Wayland surface at buffer scale 1, so a fractionally scaled output
            // builds the swapchain in points. The flag only widens `size_in_pixels()`;
            // `size()` stays logical (persisted size and SDL mouse coords).
            b.resizable().high_pixel_density();
            backend.flag_window(&mut b);
            if opts.fullscreen {
                b.fullscreen();
            }
            b.build().context("SDL window")?
        };
        // SDL wheel input remains the fallback when native Wayland capture is unavailable.
        let scroll_routing = crate::scroll_routing::ScrollRouting::new(&window);
        // Exe-embedded icon onto the title bar/taskbar; a no-op for exes that embed none.
        #[cfg(windows)]
        crate::win32::stamp_window_icon(&window);
        let mut presenter = Presenter::new(
            backend,
            &window,
            crate::vk::PresentPref {
                vsync: opts.vsync,
                allow_vrr: opts.allow_vrr,
                fullscreen: opts.fullscreen,
                // `vrr_fifo_opt_in` and `fifo_latest_ready` are resolved inside `Presenter::new`.
                // `..Default` keeps this site from breaking when the struct learns another field.
                ..Default::default()
            },
            &knobs,
            false,
        )?;
        presenter.set_video_fit(SideId::FIRST, opts.video_fit);
        presenter.set_upscale(opts.upscale);
        // A valid black frame immediately — the window is honest while the connect runs.
        presenter.present(&window, &mut [SidePicture::whole(FrameInput::Redraw)], None)?;

        let arrival_override = knobs.presenter_arrival;
        let present_priority = if arrival_override {
            tracing::info!("PUNKTFUNK_PRESENTER=arrival — presentation pacing disabled");
            PresentPriority::Latency
        } else {
            opts.present_priority
        };
        // Present completions wake the loop like decoded frames: a glass-gate reopen or a
        // smoothness slot must not wait out the event timeout.
        {
            let sender = events.event_sender();
            presenter.set_present_wake(Box::new(move || {
                let _ = sender.push_custom_event(FrameWake);
            }));
        }
        // Browse is "ready" the moment the library window presents — there may never be a
        // stream. Single mode announces on the first video frame instead.
        if opts.json_status && browse {
            emit(SessionLine::Ready);
        }

        let osd_scale_pref = knobs.osd_scale.unwrap_or(1.0);

        // The service before its SDL subsystem: a dial's params read it, and Auto reads no pad
        // until the loop pumps the first event either way.
        let (gamepad, pump) = pads;
        let shortcut_rx = gamepad.shortcut_events();
        let menu_rx = gamepad.menu_events();
        if browse {
            // Menu mode for the launcher's lifetime (an attached session supersedes translation).
            gamepad.set_menu_mode(SideId::FIRST, true);
        }

        let native = native_mode_of(&window).unwrap_or(Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        });

        let event_pump = sdl
            .event_pump()
            .map_err(|e| anyhow::anyhow!("SDL event pump: {e}"))?;
        let mouse = sdl.mouse();
        Ok(Shell {
            overlay_damage: OverlayDamage::default(),
            dropped: Vec::new(),
            ring_keyboard: None,
            typed_key: None,
            text_input_on: None,
            overlay_frame: None,
            stats_verbosity: opts.stats_verbosity,
            fullscreen: opts.fullscreen,
            pad_left_fullscreen: false,
            mouse,
            event_pump,
            native,
            focus_lost: false,
            #[cfg(target_os = "linux")]
            overlay_focus: None,
            menu_rx,
            shortcut_rx,
            screen_held: true,
            #[cfg(target_os = "linux")]
            screen_hold: pf_client_core::screen_hold::take(),
            let_go: false,
            pump,
            gamepad,
            overlay: None,
            osd_scale_pref,
            game_mode: game_mode(),
            pacing_active: !arrival_override,
            clock: WindowClock::new(native.refresh_hz),
            knobs,
            backend,
            vulkan_decode_disabled: false,
            present_priority,
            presenter: PresenterSlot::new(presenter),
            scroll_routing,
            window,
            sdl_events: events,
            sdl_video: video,
            sdl,
            opts,
            control: control::Control::default(),
            browse,
            pad_absence: PadAbsence::default(),
            layout: Sides::new(1),
            aim: aim::Aim::default(),
            streams_told: Vec::new(),
            screen: Default::default(),
            side_closed: false,
        })
    }

    /// The console overlay, the SDL gamepad subsystem and the overlay focus watch: the loop
    /// needs them, a dial does not. Pads the subsystem finds wait in SDL's queue for the
    /// loop's first pass. Browse needs the console, so its init failure is fatal there.
    pub(super) fn finish_open(&mut self, sides: &mut [Side]) -> Result<()> {
        if let Some(mut o) = self.opts.overlay.take() {
            let init = match self.presenter.shared_device() {
                Some(shared) => o.init(&shared),
                None => Err(anyhow::anyhow!(
                    "console overlay needs the Vulkan presenter; stats stay on stdout"
                )),
            };
            match init {
                Ok(()) => {
                    // Desktop platforms offer four sides; the presenter may draw fewer.
                    let playable = self.presenter.max_sides().min(4);
                    self.layout = Sides::new(o.sides(playable));
                    if self.browse {
                        o.set_sides(&self.layout);
                    }
                    self.overlay = Some(o);
                }
                Err(e) if self.browse => {
                    return Err(e).context("console UI init (required for --browse)");
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"),
                        "console-UI overlay init failed — continuing without it");
                    for side in sides.iter_mut() {
                        let blob = &self.opts.shortcuts;
                        (side.shortcuts, side.keys) =
                            super::shortcuts::adopt(blob, &self.gamepad, side.id, false);
                    }
                }
            }
        }
        let sender = self.sdl_events.event_sender();
        self.pump.bind(
            self.sdl.gamepad().context("SDL gamepad")?,
            Box::new(move || {
                let _ = sender.push_custom_event(FrameWake);
            }),
        );
        #[cfg(target_os = "linux")]
        {
            self.overlay_focus = pf_client_core::overlay_focus::OverlayFocus::start();
        }
        Ok(())
    }

    /// Whether the user already asked `st` to stop (`canceled` dial, `request_quit`, or
    /// `DisconnectLinger`). Deliberately does NOT inspect `st.handle.stop`, because the session
    /// pump sets `stop` itself in `end_session` right before emitting `SessionEvent::DeviceLost`.
    fn stream_stopping(st: &StreamState) -> bool {
        stream_user_stopping(st.canceled, st.user_stopping)
    }

    /// How `VK_ERROR_DEVICE_LOST` should be handled given the current shell and stream state.
    pub(super) fn vulkan_device_lost_action(
        &self,
        sides: &[Side],
        from_vk_decode: bool,
    ) -> super::restart::VulkanDeviceLostAction {
        let vk_video_enabled = self
            .presenter
            .as_ref()
            .and_then(|p| p.vulkan_decode())
            .is_some_and(|v| v.video_decode);
        vulkan_device_lost_action_for(
            sides,
            self.vulkan_decode_disabled,
            vk_video_enabled,
            self.browse,
            from_vk_decode,
        )
    }

    /// Whether `VK_ERROR_DEVICE_LOST` can be handled by the shell (recovery or clean user exit)
    /// rather than propagating a fatal GPU error.
    pub(super) fn can_recover_vulkan(&self, sides: &[Side], from_vk_decode: bool) -> bool {
        self.vulkan_device_lost_action(sides, from_vk_decode)
            != super::restart::VulkanDeviceLostAction::Propagate
    }

    /// Rebuild the presenter on the same SDL window with Vulkan Video decode disabled, re-init
    /// the overlay (keeping `--browse` console state intact), and redial active streams.
    pub(super) fn recover_vulkan_device_lost(
        &mut self,
        sides: &mut [Side],
        err: &anyhow::Error,
    ) -> Result<()> {
        tracing::warn!(
            error = %format!("{err:#}"),
            "GPU device lost while Vulkan Video decode was active — rebuilding presenter without Vulkan Video"
        );
        let mut saved = Vec::new();
        for (idx, side) in sides.iter_mut().enumerate() {
            let Some(mut st) = side.stream.take() else {
                continue;
            };
            self.release_stream(side.id, &mut st);
            self.ring_keyboard = events::ring_keyboard_ended(self.ring_keyboard, side.id);
            let canceled = st.canceled;
            let stopping = Self::stream_stopping(&st);
            let mut params = st.params.clone();
            if let Some(c) = &st.connector {
                params.mode = c.mode();
            }
            params.redial_wait = Duration::ZERO;
            params.sdr = !st.handle.wants_hdr();
            let redial = st.redial.clone();
            let chosen = st.chosen;
            st.shutdown(&mut self.presenter, side.id);
            if let Some(o) = self.overlay.as_mut() {
                let phase = if canceled {
                    SessionPhase::Ended(pf_client_core::connect::ConnectOutcome::Cancelled)
                } else if stopping {
                    SessionPhase::Ended(pf_client_core::connect::ConnectOutcome::Ended(None))
                } else {
                    SessionPhase::Reconnecting(pf_l10n::client::notice_reconnecting())
                };
                o.session_phase(side.id, phase);
            }
            if !stopping {
                saved.push((idx, params, redial, chosen));
            }
        }

        // Quiesce the old device before releasing overlay GPU allocations and rebuilding.
        self.presenter.wait_idle();
        self.overlay_frame = None;
        self.overlay_damage = OverlayDamage::default();
        self.screen = Default::default();
        self.clock = WindowClock::new(self.native.refresh_hz);
        if let Some(o) = self.overlay.as_mut() {
            o.release_gpu();
        }
        self.vulkan_decode_disabled = true;
        let pref = crate::vk::PresentPref {
            vsync: self.opts.vsync,
            allow_vrr: self.opts.allow_vrr,
            fullscreen: self.fullscreen,
            ..Default::default()
        };
        let backend = self.backend;
        let window = &self.window;
        let knobs = &self.knobs;
        self.presenter
            .rebuild(|| Presenter::new(backend, window, pref, knobs, true))?;
        {
            let sender = self.sdl_events.event_sender();
            self.presenter.set_present_wake(Box::new(move || {
                let _ = sender.push_custom_event(FrameWake);
            }));
        }
        for side in sides.iter() {
            self.presenter.set_video_fit(side.id, self.opts.video_fit);
        }
        self.presenter.set_upscale(self.opts.upscale);
        self.present_sides(|_| FrameInput::Redraw)?;

        if let Some(mut o) = self.overlay.take() {
            let init = match self.presenter.shared_device() {
                Some(shared) => o.init(&shared),
                None => Err(anyhow::anyhow!(
                    "console overlay needs the Vulkan presenter; stats stay on stdout"
                )),
            };
            match init {
                Ok(()) => self.overlay = Some(o),
                Err(e) if self.browse => {
                    return Err(e).context("console UI re-init after device lost");
                }
                Err(e) => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "console-UI overlay re-init failed after device lost — continuing without it"
                    );
                    for side in sides.iter_mut() {
                        let blob = &self.opts.shortcuts;
                        (side.shortcuts, side.keys) =
                            super::shortcuts::adopt(blob, &self.gamepad, side.id, false);
                    }
                }
            }
        }

        let alone = saved.len() == 1;
        let vulkan = self.presenter.vulkan_decode();
        for (idx, mut params, redial, chosen) in saved {
            let side_id = sides[idx].id;
            let force_software = Arc::new(AtomicBool::new(false));
            params.force_software = force_software.clone();
            params.vulkan = vulkan.clone();
            // Re-gate video capabilities that required Vulkan Video decode (4:4:4 is Vulkan-only;
            // 10-bit/HDR may also have relied on Vulkan Video on this adapter).
            if !pf_client_core::video::hevc_444_hardware_decodable(vulkan.as_ref()) {
                params.video_caps &= !punktfunk_core::quic::VIDEO_CAP_444;
            }
            let can_ten_bit = vulkan.as_ref().is_some()
                && pf_client_core::video::ten_bit_decodable(
                    vulkan.as_ref(),
                    &params.decoder,
                    params.preferred_codec,
                );
            if !can_ten_bit {
                params.video_caps &=
                    !(punktfunk_core::quic::VIDEO_CAP_10BIT | punktfunk_core::quic::VIDEO_CAP_HDR);
                params.display_hdr = None;
            }
            self.presenter.set_video_fit(side_id, chosen.video_fit);
            if alone {
                self.presenter.set_upscale(params.upscale);
            }
            let mut next = self.start_stream(side_id, params, force_software, None, alone);
            next.redial = redial;
            next.chosen = chosen;
            sides[idx].stream = Some(next);
        }
        Ok(())
    }

    /// Lock and grab for an engaged capture, in its mouse model and within its grants.
    pub(super) fn capture_on(&mut self, cap: &Capture) {
        apply_capture(
            &mut self.window,
            &self.mouse,
            true,
            cap.desktop(),
            cap.inhibit_shortcuts(),
            cap.grants(),
        );
    }

    /// Hand the pointer and the keyboard back to the desktop. Released, no stream grabs the
    /// keyboard, whatever its launch said about shortcuts.
    pub(super) fn capture_off(&mut self) {
        apply_capture(&mut self.window, &self.mouse, false, false, false, 0);
    }

    /// [`Self::capture_off`] for the stream of `side`. Only the keyboard's side holds the
    /// window's grab, so another side's stream leaves it alone.
    pub(super) fn capture_off_for(&mut self, side: SideId) {
        if side == self.layout.keyboard() {
            self.capture_off();
        }
    }

    /// Resize the window to `picture`, the size the stream is shown at (its view, else its
    /// mode), within the display's usable area, before the stream starts. Returns the pixel
    /// size asked for, which X11 applies later. A stream under Match-window (`match_window`)
    /// and fullscreen keep the size they own and return `None`.
    pub(super) fn size_to_stream(
        &mut self,
        picture: (u32, u32),
        match_window: bool,
    ) -> Option<(u32, u32)> {
        if self.fullscreen || match_window {
            return None;
        }
        let area = self
            .window
            .get_display()
            .and_then(|d| d.get_usable_bounds())
            .ok()?;
        // Windows and X11 report the frame; Wayland reports none.
        let frame = self.window.border_size().unwrap_or_default();
        let density = self.window.pixel_density();
        let (w, h, x, y) = stream_window_rect(picture, density, frame, area, self.opts.window_pos);
        tracing::info!(w, h, "window sized to the stream");
        self.window.set_size(w, h).ok()?;
        use sdl3::video::WindowPos::Positioned;
        self.window.set_position(Positioned(x), Positioned(y));
        let px = |v: u32| (v as f32 * density).round().max(1.0) as u32;
        Some((px(w), px(h)))
    }
}

/// Window size and client-area origin for a `stream`-pixel picture: its size at `density`
/// pixels per window unit, shrunk with the aspect kept until it and its `frame` (top, left,
/// bottom, right) fit `area`. Centred in `area`, or `pos` pulled back inside it.
fn stream_window_rect(
    stream: (u32, u32),
    density: f32,
    frame: (u16, u16, u16, u16),
    area: sdl3::rect::Rect,
    pos: Option<(i32, i32)>,
) -> (u32, u32, i32, i32) {
    let [top, left, bottom, right] = [frame.0, frame.1, frame.2, frame.3].map(i32::from);
    let (aw, ah) = (area.width() as i32, area.height() as i32);
    let density = if density.is_finite() && density > 0.0 {
        density
    } else {
        1.0
    };
    let (w, h) = (
        stream.0.max(1) as f32 / density,
        stream.1.max(1) as f32 / density,
    );
    let k = ((aw - left - right).max(1) as f32 / w)
        .min((ah - top - bottom).max(1) as f32 / h)
        .min(1.0);
    let (w, h) = (
        (w * k).round().max(1.0) as i32,
        (h * k).round().max(1.0) as i32,
    );
    let (lo_x, hi_x) = (area.x() + left, area.x() + aw - right - w);
    let (lo_y, hi_y) = (area.y() + top, area.y() + ah - bottom - h);
    let (x, y) = match pos {
        Some((x, y)) => (x.clamp(lo_x, hi_x.max(lo_x)), y.clamp(lo_y, hi_y.max(lo_y))),
        None => ((lo_x + hi_x) / 2, (lo_y + hi_y) / 2),
    };
    (w as u32, h as u32, x, y)
}

impl Shell {
    /// This pass's overlay: expire each side's session notice, settle its End game, hold or
    /// release the screen saver, gather every side's console facts once and render one frame
    /// over them, then tell the damage tracker what changed. Browse needs the console, so a
    /// frame error is fatal there. While a title plays here the console only ticks: no frame
    /// is asked for.
    pub(super) fn overlay_tick(&mut self, sides: &mut [Side]) -> Result<()> {
        for side in sides.iter_mut() {
            let id = side.id;
            let Some(st) = side.stream.as_mut() else {
                continue;
            };
            // A running send keeps its progress line up, also while no byte moves.
            if st.sends.is_empty()
                && st
                    .session_notice
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(ACCESS_NOTICE_S))
            {
                st.session_notice = None;
            }
            if let Some(said) = st.host_notice.as_ref().and_then(|rx| rx.try_recv().ok()) {
                st.host_notice = None;
                st.session_notice = Some((said, Instant::now()));
            }
            // The game is gone (or already was): leave as End stream does. Anything else
            // keeps the stream and says why.
            let answer = st
                .ending_game
                .as_ref()
                .and_then(|(title, rx)| rx.try_recv().ok().map(|a| (title.clone(), a)));
            if let Some((title, answer)) = answer {
                st.ending_game = None;
                pf_client_core::library::invalidate_running(&st.fp_hex);
                use pf_client_core::library::GameEnd;
                if matches!(answer, GameEnd::Ended | GameEnd::NotRunning) {
                    st.request_quit();
                    self.capture_off();
                } else {
                    st.session_notice = Some((answer.notice(&title), Instant::now()));
                }
            }
            // Waits its turn behind a notice that is up.
            if !st.limited_said && st.session_notice.is_none() && self.gamepad.limited(id) {
                st.limited_said = true;
                let said = pf_l10n::desktop::desktop_notice_deck_controls_limited();
                st.session_notice = Some((said.into(), Instant::now()));
            }
        }
        self.screen_saver_tick(sides);
        if self.let_go {
            if let Some(o) = self.overlay.as_mut() {
                o.tick();
            }
            return Ok(());
        }
        if self.overlay.is_some() {
            let parts: Vec<Rect> = sides.iter().map(|side| self.part(side.id)).collect();
            let facts: Vec<_> = (sides.iter_mut().zip(parts))
                .map(|(side, part)| self.overlay_facts(side, part))
                .collect();
            let ctxs: Vec<FrameCtx> = facts.iter().map(|f| f.ctx()).collect();
            if let Some(o) = self.overlay.as_mut() {
                match o.frame(&ctxs) {
                    Ok(f) => self.overlay_frame = f,
                    Err(e) => {
                        if super::pace::device_lost(&e) {
                            return Err(e).context("GPU device lost");
                        }
                        if self.browse {
                            return Err(e).context("console UI frame (required for --browse)");
                        }
                        tracing::warn!(error = %format!("{e:#}"),
                            "overlay frame failed — disabling the console UI");
                        // The overlay's drop frees images its submits and the last present may
                        // still use. The pump decodes on: no device-wide idle.
                        self.presenter.quiesce_queue();
                        self.overlay = None;
                        self.overlay_frame = None;
                    }
                }
            }
        }
        self.overlay_damage
            .rendered(self.overlay_frame.as_ref().map(|f| f.image));
        // The native lane shows the overlay on its own surface; the swapchain path draws it.
        self.presenter
            .sync_native_overlay(self.overlay_frame.as_ref(), self.window.size());
        Ok(())
    }

    /// SDL holds the screen saver off while the window lives, and any side can hold it. A
    /// stream whose player turned "Keep screen awake" off gives it back once their input goes
    /// quiet, so the desktop's own saver runs over a game left alone. A side with no stream
    /// holds, unless a title plays here: the game is what holds the screen then. In a flatpak
    /// the same hold also goes to the screen saver's bus name (`screen_hold`), which SDL does
    /// not ask there.
    fn screen_saver_tick(&mut self, sides: &[Side]) {
        let holds = |stream: Option<&StreamState>| {
            stream
                .and_then(|st| Some((st, st.connector.as_ref()?)))
                .is_none_or(|(st, c)| {
                    punktfunk_core::client::holds_screen_awake(st.params.keep_awake, c.input_idle())
                })
        };
        let hold = !self.let_go && sides.iter().any(|side| holds(side.stream.as_ref()));
        if hold != self.screen_held {
            self.screen_held = hold;
            #[cfg(target_os = "linux")]
            {
                use pf_client_core::screen_hold;
                self.screen_hold = if hold { screen_hold::take() } else { None };
            }
            let set = if hold {
                self.sdl_video.disable_screen_saver()
            } else {
                self.sdl_video.enable_screen_saver()
            };
            if let Err(e) = set {
                tracing::debug!(error = %e, hold, "screen saver hold not changed");
            }
        }
    }
}

impl Shell {
    /// Present the overlay alone when no video frame carried it: every pass across a
    /// resize scrim (the host's rebuild gap), and once per change while browsing or
    /// after a mid-stream picture has gone still. An idle console hands back the same
    /// image, so browsing presents only what the overlay re-rendered. Nothing while a title
    /// plays here: its window is in front. A stream with a picture and no scrim carries every
    /// side's overlay on its frames, so the other sides' scrims, connect cards and consoles
    /// present alone only after its picture has gone still: one present a refresh, and the
    /// fast side never waits behind a slow one. The swapchain goes back to SDR only once every
    /// side is idle.
    pub(super) fn present_overlay_alone(
        &mut self,
        sides: &[Side],
        presented_video: bool,
    ) -> Result<()> {
        if self.let_go {
            return Ok(());
        }
        let streams = || sides.iter().filter_map(|side| side.stream.as_ref());
        let idle = |side: &Side| side.stream.as_ref().is_none_or(|s| s.connector.is_none());
        let carried = streams().any(|s| s.last_video.is_some() && !s.resize_overlay.active());
        let resize_scrim = !carried && streams().any(|s| s.resize_overlay.active());
        let all_idle = self.browse && sides.iter().all(idle);
        let still_picture = streams().any(|s| s.last_video.is_some())
            && self.overlay_damage.take_due(Instant::now());
        // Connected with no picture yet: the console's connect card is all there is to show.
        let card_alone = self.browse
            && !carried
            && sides.iter().any(|side| {
                side.stream.as_ref().is_some_and(|s| s.last_video.is_none())
                    && (self.overlay.as_ref()).is_some_and(|o| o.console_visible(side.id))
            });
        let browse_changed = (all_idle || card_alone) && self.overlay_damage.take_dirty();
        if !presented_video && (resize_scrim || browse_changed || still_picture) {
            // The UI owns the screen: hand the swapchain back to SDR. A finished PQ stream
            // leaves HDR10 live, and UI presents carry no frame. Not applied to
            // `resize_scrim`: that gap is still an HDR session, and flipping would rebuild
            // the swapchain twice.
            if all_idle {
                self.presenter.leave_hdr(&self.window)?;
            }
            self.present_sides(|_| FrameInput::Redraw)?;
        }
        Ok(())
    }

    /// `side`'s part of the window, in pixels: the whole window while it is the only side.
    pub(super) fn part(&self, side: SideId) -> Rect {
        let (w, h) = self.window.size_in_pixels();
        let whole = Rect { x: 0, y: 0, w, h };
        (self.layout.rects(w, h).find(|&(s, _)| s == side)).map_or(whole, |(_, part)| part)
    }

    /// One present of every side with the overlay: `input` gives a side's new frame, or
    /// `Redraw` for its last picture. One side covers the whole window; several each cover
    /// their part. Busy leaves each frame in its picture; otherwise each is taken.
    pub(super) fn present_sides<'a>(
        &mut self,
        mut input: impl FnMut(SideId) -> FrameInput<'a>,
    ) -> Result<(Presented, Vec<SidePicture<'a>>)> {
        let (w, h) = self.window.size_in_pixels();
        let lone = self.layout.count() == 1;
        let mut pics: Vec<SidePicture<'a>> = (self.layout.rects(w, h))
            .map(|(side, part)| {
                let pic = SidePicture::whole(input(side));
                let rect = if lone { pic.rect } else { part };
                SidePicture { side, rect, ..pic }
            })
            .collect();
        let overlay = self.overlay_frame.as_ref();
        let presented = self.presenter.present(&self.window, &mut pics, overlay)?;
        Ok((presented, pics))
    }
}

/// The window's display mode as a stream request: size, density and refresh. `None` for
/// a display that reports no mode or a zero size, which would stream a 0×0 request.
pub(super) fn native_mode_of(window: &sdl3::video::Window) -> Option<Mode> {
    window
        .get_display()
        .and_then(|d| d.get_mode())
        .ok()
        .map(|m| native_mode(m.w, m.h, m.pixel_density, m.refresh_rate))
        .filter(|m| m.width > 0 && m.height > 0)
        .map(|m| at_stated_rate(window, m))
}

/// `mode` at the rate the window's monitor shows ([`pf_client_core::display_rate`]): SDL reads
/// whole hertz there, snapped to the nearest DXGI mode, and under Dynamic refresh rate the
/// lower rate Windows shows apps.
#[cfg(windows)]
fn at_stated_rate(window: &sdl3::video::Window, mode: Mode) -> Mode {
    match crate::win32::window_monitor(window) {
        Some(monitor) => mode.at_millihz(pf_client_core::display_rate::monitor_shown_mhz(
            monitor,
            mode.millihz(),
        )),
        None => mode,
    }
}

/// Elsewhere SDL states the rate itself.
#[cfg(not(windows))]
fn at_stated_rate(_window: &sdl3::video::Window, mode: Mode) -> Mode {
    mode
}

/// Apply capture to the window: pointer lock (relative mouse + hidden cursor) and a
/// keyboard grab so system chords, Alt+F4 included, reach the host while captured. SDL
/// grabs per platform (low-level hook / shortcuts-inhibit / XGrabKeyboard); on Windows it
/// also closes the window on Alt+F4 under the grab unless told not to.
///
/// `inhibit` is [`Settings::inhibit_shortcuts`] — off leaves system chords with the
/// local shell. It only ever *removes* a grab: releasing input always hands chords back.
///
/// The `desktop` mouse model never locks: the pointer roams freely and the local cursor
/// is hidden over the window. The keyboard grab follows `inhibit` in both models —
/// desktop mode's unlocked pointer clicking another window is the way back.
/// `desktop` only matters while `on`.
///
/// `grants`: no pointer lock without POINTER, no keyboard grab without KEYBOARD.
/// On-sites pass `Capture::grants()`; off-sites pass `0`.
pub(super) fn apply_capture(
    window: &mut sdl3::video::Window,
    mouse: &sdl3::mouse::MouseUtil,
    on: bool,
    desktop: bool,
    inhibit: bool,
    grants: u32,
) {
    use punktfunk_core::quic::{GRANT_KEYBOARD, GRANT_POINTER};
    let pointer = grants & GRANT_POINTER != 0;
    mouse.set_relative_mouse_mode(window, on && !desktop && pointer);
    // The local cursor hides only while the host's cursor stands in for it — without
    // POINTER no send lands, so hiding it would leave a keyboard-only session with no cursor.
    mouse.show_cursor(!(on && pointer));
    let grab = crate::route::keyboard_grab(on, inhibit, grants & GRANT_KEYBOARD != 0);
    sdl3::hint::set("SDL_WINDOWS_CLOSE_ON_ALT_F4", if grab { "0" } else { "1" });
    if !window.set_keyboard_grab(grab) && grab {
        // The one refusal SDL reports is a missing mechanism. Said once per process: the
        // answer never changes mid-session. Under gamescope that is expected (it has no
        // shortcuts of its own) so it stays at debug rather than a warning.
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            let err = sdl3::get_error();
            if pf_client_core::gamescope::under_gamescope() {
                tracing::debug!(error = %err, "no keyboard grab under gamescope — chords already ours");
            } else {
                tracing::warn!(
                    error = %err,
                    "capture system shortcuts is on, but this compositor offers no way to grab \
                     the keyboard — system chords stay with the local shell"
                );
            }
        }
    }
}

/// Overlay chrome UI scale: SDL's window display scale times `knobs.osd_scale`.
///
/// `SDL_GetWindowDisplayScale` returns `0.0` when it cannot resolve the display; a 0
/// multiplier would collapse the OSD to an invisible panel. The 4× ceiling keeps a
/// bogus scale from covering the stream.
pub(super) fn overlay_scale(display_scale: f32, pref: f32) -> f32 {
    let base = if display_scale.is_finite() && display_scale > 0.0 {
        display_scale
    } else {
        1.0
    };
    let pref = if pref.is_finite() && pref > 0.0 {
        pref
    } else {
        1.0
    };
    (base * pref).clamp(0.5, 4.0)
}

/// [`FrameCtx::game_mode`] now: Steam's interface size under gamescope, `1.0` when Steam's
/// file does not answer.
pub(super) fn game_mode() -> Option<f32> {
    in_gamescope().then(|| pf_client_core::gamescope::steam_ui_scale().unwrap_or(1.0))
}

/// How long a session notice (an access change, a host action's answer) holds the pill
/// slot. The chip keeps the standing truth.
pub(super) const ACCESS_NOTICE_S: u64 = 6;

/// Capture hint, the words the user reads while released: one field per keyboard shortcut
/// that moves the capture or ends the stream, the pad's way out in place of mouse mode and
/// stats. An action with no key has no field.
pub(super) fn capture_hint(pad: bool, shortcuts: &Shortcuts) -> String {
    use pf_l10n::desktop as d;
    let key = |slot| shortcuts.hint(&Action::Slot(slot), Device::Keyboard);
    let mut fields = vec![pf_l10n::client::notice_capture_click().to_string()];
    fields.extend(key(SlotId::ReleaseInput).map(d::desktop_capture_release));
    if pad {
        fields.extend(key(SlotId::EndStream).map(d::desktop_capture_disconnect));
        fields.extend(crate::overlay::leave_line(shortcuts, Device::Pad));
    } else {
        fields.extend(key(SlotId::MouseMode).map(d::desktop_capture_mouse_mode));
        fields.extend(key(SlotId::EndStream).map(d::desktop_capture_disconnect));
        fields.extend(key(SlotId::Stats).map(d::desktop_capture_stats));
    }
    fields.join(" · ")
}

/// Pure helper behind [`Shell::stream_stopping`]: only user-initiated stops (`canceled` or
/// `user_stopping`) suppress recovery, never the pump's own `handle.stop` flag.
fn stream_user_stopping(canceled: bool, user_stopping: bool) -> bool {
    canceled || user_stopping
}

/// Core of [`Shell::vulkan_device_lost_action`], separated from the live presenter/window so
/// tests can pass real [`Side`] / [`StreamState`] values (including a pump whose `handle.stop`
/// was set by `end_session` before emitting `SessionEvent::DeviceLost`).
fn vulkan_device_lost_action_for(
    sides: &[Side],
    vulkan_decode_disabled: bool,
    vk_video_enabled: bool,
    browse: bool,
    from_vk_decode: bool,
) -> super::restart::VulkanDeviceLostAction {
    let env_decoder = std::env::var("PUNKTFUNK_DECODER").ok();
    let streams: Vec<super::restart::VulkanRecoveryStream<'_>> = sides
        .iter()
        .filter_map(|s| s.stream.as_ref())
        .map(|st| super::restart::VulkanRecoveryStream {
            allows_fallback: pf_client_core::video::allows_vulkan_fallback_for(
                env_decoder.as_deref(),
                st.params.decoder.as_str(),
            ),
            pinned_vulkan: pf_client_core::video::decode_pinned_to_vulkan_for(
                env_decoder.as_deref(),
                st.params.decoder.as_str(),
            ),
            active_decoder: st.facts.decoder,
            stopping: Shell::stream_stopping(st),
        })
        .collect();
    super::restart::vulkan_device_lost_action(&super::restart::VulkanRecoveryFacts {
        already_disabled: vulkan_decode_disabled,
        vk_video_enabled,
        from_vk_decode,
        browse,
        streams: &streams,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop's defaults read as the default chords in the capture hint.
    #[test]
    fn the_default_capture_hint_names_the_default_chords() {
        use pf_l10n::{client as c, desktop as d};
        let s = pf_client_core::shortcuts::defaults(
            pf_client_core::shortcuts::Client::Desktop,
            false,
            "auto",
        );
        let pad = [
            c::notice_capture_click().to_string(),
            d::desktop_capture_release("Ctrl+Alt+Shift+Q"),
            d::desktop_capture_disconnect("Ctrl+Alt+Shift+D"),
            c::notice_exit_hold("L1 + R1 + Start + Select"),
        ];
        assert_eq!(capture_hint(true, &s), pad.join(" · "));
        let keys = [
            c::notice_capture_click().to_string(),
            d::desktop_capture_release("Ctrl+Alt+Shift+Q"),
            d::desktop_capture_mouse_mode("Ctrl+Alt+Shift+M"),
            d::desktop_capture_disconnect("Ctrl+Alt+Shift+D"),
            d::desktop_capture_stats("Ctrl+Alt+Shift+S"),
        ];
        assert_eq!(capture_hint(false, &s), keys.join(" · "));
        let leave = crate::overlay::leave_line(&s, Device::Keyboard);
        assert_eq!(leave, Some(c::notice_exit_keys("Ctrl+Alt+Shift+D")));
    }

    #[test]
    fn stream_window_fits_the_usable_area() {
        let area = sdl3::rect::Rect::new(0, 0, 1920, 1032);
        // 1080p on a 1080p panel with a taskbar and a 31 px title bar: shrunk, aspect kept,
        // the frame flush with the usable area's top and bottom.
        assert_eq!(
            stream_window_rect((1920, 1080), 1.0, (31, 1, 1, 1), area, None),
            (1778, 1000, 71, 31)
        );
        // Room to spare: the stream's own size, centred.
        let big = sdl3::rect::Rect::new(0, 0, 2560, 1400);
        assert_eq!(
            stream_window_rect((1920, 1080), 1.0, (0, 0, 0, 0), big, None),
            (1920, 1080, 320, 160)
        );
        // Wayland at 200 %: window units are points.
        assert_eq!(
            stream_window_rect((1920, 1080), 2.0, (0, 0, 0, 0), big, None).0,
            960
        );
        // A shell's spot that would spill off the right edge is pulled back inside.
        let (w, _, x, y) =
            stream_window_rect((1920, 1080), 1.0, (0, 0, 0, 0), big, Some((900, 50)));
        assert_eq!((x + w as i32, y), (2560, 50));
        // A bogus density or a zero mode never yields a zero window.
        let (w, h, ..) = stream_window_rect((0, 0), f32::NAN, (0, 0, 0, 0), big, None);
        assert!(w >= 1 && h >= 1);
    }

    #[test]
    fn overlay_scale_follows_dpi_and_survives_a_bogus_display() {
        assert_eq!(overlay_scale(1.0, 1.0), 1.0);
        assert_eq!(overlay_scale(1.5, 1.0), 1.5);
        assert_eq!(overlay_scale(2.0, 1.0), 2.0);
        // `knobs.osd_scale` multiplies the display's own scale, it does not replace it.
        assert_eq!(overlay_scale(2.0, 1.25), 2.5);
        // SDL reports 0.0 when it cannot resolve the window's display — must not collapse
        // the panel to nothing.
        assert_eq!(overlay_scale(0.0, 1.0), 1.0);
        assert_eq!(overlay_scale(f32::NAN, 1.0), 1.0);
        assert_eq!(overlay_scale(-2.0, 1.0), 1.0);
        // A garbage preference degrades to "just the DPI", never to zero.
        assert_eq!(overlay_scale(1.5, 0.0), 1.5);
        assert_eq!(overlay_scale(1.5, f32::NAN), 1.5);
        // Clamped both ways so nothing can hide the OSD or bury the stream under it.
        assert_eq!(overlay_scale(1.0, 100.0), 4.0);
        assert_eq!(overlay_scale(1.0, 0.01), 0.5);
    }

    /// The session pump sets `handle.stop` in `end_session` right before sending
    /// `SessionEvent::DeviceLost`. That pump-side stop must NOT mark the stream as user-stopping,
    /// or decoder-reported device loss would skip recovery and exit the session.
    #[test]
    fn pump_device_lost_stop_does_not_suppress_recovery() {
        let (handle, ev_tx) = SessionHandle::stopped_for_test();
        ev_tx
            .try_send(SessionEvent::DeviceLost("VK_ERROR_DEVICE_LOST".into()))
            .unwrap();
        assert!(
            handle.stop.load(Ordering::Acquire),
            "pump end_session sets handle.stop before emitting DeviceLost"
        );
        let force_software = Arc::new(AtomicBool::new(false));
        let params = SessionParams::from_plan(
            &pf_client_core::trust::Settings::default(),
            false,
            None,
            None,
            None,
            pf_client_core::session::Dial {
                host: "127.0.0.1".into(),
                port: 9777,
                pin: [0; 32],
                advert_pq: None,
                launch: None,
                profile: None,
                connect_timeout: Duration::from_secs(5),
            },
            pf_client_core::session::Probes {
                mode: Mode {
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60,
                    refresh_mhz: 60_000,
                },
                vulkan: None,
                display_hdr: None,
                hdr_enabled: false,
                identity: (String::new(), String::new()),
                gamepad: punktfunk_core::config::GamepadPref::Auto,
                force_software: force_software.clone(),
                stats_verbosity: StatsVerbosity::from_index(0),
                hevc_444_hardware: false,
            },
        );
        let mut st = StreamState::from_handle_for_test(handle, params, force_software);
        st.facts.decoder = "native-vulkan";
        assert!(
            !Shell::stream_stopping(&st),
            "pump-side handle.stop must not look like user stop"
        );
        let mut sides = [Side::new(
            SideId::FIRST,
            Some(st),
            (
                std::rc::Rc::default(),
                super::shortcuts::Keys::new(Vec::new()),
            ),
        )];
        assert_eq!(
            vulkan_device_lost_action_for(&sides, false, true, false, true),
            super::restart::VulkanDeviceLostAction::Recover
        );
        // Once the user calls `request_quit` during the hang, single-session exits cleanly
        // and console rebuilds empty.
        sides[0].stream.as_mut().unwrap().request_quit();
        assert!(Shell::stream_stopping(sides[0].stream.as_ref().unwrap()));
        assert_eq!(
            vulkan_device_lost_action_for(&sides, false, true, false, true),
            super::restart::VulkanDeviceLostAction::CleanExit
        );
        assert_eq!(
            vulkan_device_lost_action_for(&sides, false, true, true, true),
            super::restart::VulkanDeviceLostAction::Recover
        );
    }
}
