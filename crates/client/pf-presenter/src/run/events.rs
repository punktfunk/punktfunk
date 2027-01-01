//! Input: SDL events into capture, touch into the gesture engine, and the pad mask.

use super::pace::bump_stats_tier;
use super::*;
use crate::route::{route, Kind, RouteFacts, Target};
use pf_client_core::shortcuts::Out;
use sdl3::keyboard::{Scancode, TextInputOptions, TextInputType};

impl Shell {
    /// One SDL event: a held typed key goes out unless this is its text, [`aim`] picks the
    /// side it acts on (a click moves the keyboard there, and the side it leaves lets go), a
    /// drag past its window's edge lands on the window under it, that side's console gives its
    /// verdict, then [`route`] picks who takes it, and this performs. `Break` ends the session.
    pub(super) fn on_event(
        &mut self,
        sides: &mut [Side],
        event: Event,
    ) -> Result<ControlFlow<Outcome>> {
        let kb = keyboard_at(sides, &self.layout);
        // A drop names its files one event each. They go to the keyboard's side: SDL says
        // which window took a drop, not where in it.
        match &event {
            Event::DropBegin { .. } => self.dropped.clear(),
            Event::DropFile { filename, .. } => self.dropped.push(filename.into()),
            Event::DropComplete { .. } => {
                let paths = std::mem::take(&mut self.dropped);
                self.send_files(&mut sides[kb], paths);
            }
            _ => {}
        }
        if !matches!(event, Event::TextInput { .. }) {
            self.send_typed_key(&mut sides[kb]);
        }
        let i = match self.aim_event(&sides[kb], &event) {
            aim::Target::Window => Some(kb),
            aim::Target::Side(side) => at(sides, side),
            aim::Target::Click(side) => {
                let i = at(sides, side);
                if i.is_some_and(|i| i != kb) {
                    self.leave(&mut sides[kb]);
                    self.layout.click(side);
                    self.gamepad.set_sides(&self.layout);
                }
                i
            }
        };
        // A side the window closed takes nothing.
        let Some(i) = i else {
            return Ok(ControlFlow::Continue(()));
        };
        let side = &mut sides[i];
        let event = self.across_windows(&mut side.stream, event);
        let screen = event
            .get_window_id()
            .and_then(|id| side.stream.as_ref()?.screens.screen_of(id));
        let overlay_took = self.overlay_takes(side.id, &event, screen.is_none());
        let keys = Self::key_step(&mut side.keys, &event, overlay_took);
        let fired = keys.iter().any(|o| matches!(o, Out::Fire(..)));
        let facts = RouteFacts {
            on_primary: event.get_window_id() == Some(self.window.id()),
            on_screen: screen.is_some(),
            overlay_took,
            ring_open: side.ring_was_open,
            inhibit_shortcuts: (side.stream.as_ref())
                .and_then(|st| st.capture.as_ref())
                .is_some_and(Capture::inhibit_shortcuts),
            native_scroll: self.scroll_routing.native_active,
            wheel_blocked: self.scroll_routing.blocked,
            captured: self.scroll_routing.captured_before,
        };
        match route(kind_of(&event, fired), &facts) {
            Target::Overlay => self.scroll_routing.consumed(&event),
            Target::Screen => {
                if let Some(screen) = screen {
                    let recover = self.can_recover_vulkan(sides, false);
                    self.on_screen_event(&mut sides[i], screen, event, recover)?;
                }
            }
            Target::Chord => self.on_key_shortcut(&mut sides[i], keys),
            Target::Capture => self.on_capture_event(&mut sides[i], event),
            Target::Gesture => self.on_finger_event(&mut sides[i], event),
            Target::Window => {
                if let Event::Window { win_event, .. } = event {
                    self.on_window_event(sides, win_event)?;
                }
            }
            Target::Loop => self.on_loop_event(sides, event),
            Target::Quit => {
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    st.request_quit();
                }
                return Ok(ControlFlow::Break(Outcome::Ended(None)));
            }
            Target::Drop => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    /// The side `event` acts on, by [`aim::Aim`]; `kb` is the side the keyboard is on.
    fn aim_event(&mut self, kb: &Side, event: &Event) -> aim::Target {
        let (pw, ph) = self.window.size_in_pixels();
        let (lw, lh) = self.window.size();
        // Window coordinates and window-normalized fingers, as window pixels.
        let px = |x: f32, y: f32| {
            let x = x * pw as f32 / lw.max(1) as f32;
            (
                x.max(0.0) as u32,
                (y * ph as f32 / lh.max(1) as f32).max(0.0) as u32,
            )
        };
        let input = match *event {
            Event::KeyDown { .. } | Event::KeyUp { .. } | Event::TextInput { .. } => {
                aim::Input::Keys
            }
            Event::MouseMotion { x, y, .. }
            | Event::MouseWheel {
                mouse_x: x,
                mouse_y: y,
                ..
            } => {
                let (x, y) = px(x, y);
                aim::Input::Pointer { x, y }
            }
            Event::MouseButtonDown { x, y, .. } => {
                let (x, y) = px(x, y);
                aim::Input::Press { x, y }
            }
            Event::MouseButtonUp { .. } => aim::Input::Lift,
            Event::FingerDown {
                finger_id, x, y, ..
            } => {
                let (x, y) = px(x * lw as f32, y * lh as f32);
                aim::Input::Touch {
                    finger: finger_id,
                    x,
                    y,
                }
            }
            Event::FingerMotion { finger_id, .. } => aim::Input::Finger {
                finger: finger_id,
                gone: false,
            },
            Event::FingerUp { finger_id, .. } | Event::FingerCanceled { finger_id, .. } => {
                aim::Input::Finger {
                    finger: finger_id,
                    gone: true,
                }
            }
            _ => aim::Input::Window,
        };
        let cap = kb.stream.as_ref().and_then(|st| st.capture.as_ref());
        let facts = aim::Facts {
            layout: &self.layout,
            size: (pw, ph),
            locked: cap.is_some_and(|cap| cap.captured() && !cap.desktop()),
        };
        self.aim.step(input, &facts)
    }

    /// The keyboard leaves `side`: what it holds there lifts first ([`aim::leave`]), in the
    /// side's shortcuts too.
    pub(super) fn leave(&mut self, side: &mut Side) {
        side.keys.lift();
        let captured = (side.stream.as_ref())
            .and_then(|st| st.capture.as_ref())
            .map(|cap| cap.captured());
        let drawn = (self.overlay.as_ref())
            .is_some_and(|o| o.console_visible(side.id) || o.ring_open(side.id));
        let leave = aim::leave(captured, drawn);
        if let Some(cap) = side.capture_mut() {
            if leave.release && cap.release(true) {
                self.capture_off();
            }
            if leave.lift {
                cap.flush_held();
            }
        }
        if let (true, Some(o)) = (leave.cancel, self.overlay.as_mut()) {
            o.handle_pointer(side.id, PointerInput::Cancel);
        }
    }

    /// A key into `keys`, the shortcuts of the side it lands on: a first press the console did
    /// not take, and every release, so a key the console took on its way up never stays down in
    /// the engine.
    fn key_step(keys: &mut shortcuts::Keys, event: &Event, overlay_took: bool) -> Vec<Out> {
        match *event {
            Event::KeyDown {
                keycode,
                scancode: Some(sc),
                repeat: false,
                ..
            } if !overlay_took => keys.press(keycode, sc),
            Event::KeyUp {
                scancode: Some(sc), ..
            } => {
                keys.release(sc);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The verdict of `side`'s console, asked before routing: keys and text anywhere; the
    /// pointer and fingers in its part's own pixels, off a further screen's window.
    fn overlay_takes(&mut self, side: SideId, event: &Event, off_screen: bool) -> bool {
        let part = self.part(side);
        let Some(o) = self.overlay.as_mut() else {
            return false;
        };
        o.handle_event(side, event)
            || (off_screen
                && overlay_pointer(event, &self.window)
                    .is_some_and(|input| o.handle_pointer(side, in_part(input, part))))
    }

    /// The console holds `side`'s stream: its ring or its map is up, or a launch holds over it.
    pub(super) fn overlay_holds(&self, side: SideId) -> bool {
        (self.overlay.as_ref()).is_some_and(|o| {
            o.ring_open(side) || o.holds_stream(side) || o.map_open(side).is_some()
        })
    }

    /// A further screen's window event or pointer move; its close button gives that
    /// monitor back.
    fn on_screen_event(
        &mut self,
        side: &mut Side,
        screen: u8,
        event: Event,
        recover_device_lost: bool,
    ) -> Result<()> {
        match event {
            Event::Window {
                win_event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(st) = side.stream.as_mut() {
                    self.close_screen(st, screen);
                }
            }
            Event::Window { win_event, .. } => {
                if let Some(st) = side.stream.as_mut() {
                    st.screens
                        .on_window_event(screen, win_event, recover_device_lost)?;
                }
            }
            Event::MouseMotion { x, y, .. } => {
                self.on_screen_motion(&mut side.stream, screen, x, y)
            }
            _ => {}
        }
        Ok(())
    }

    /// The stream's keys, text, buttons, motion and SDL wheel. Windows never auto-repeats
    /// injected input, so a held key needs its repeats. While SDL text input is on toward a
    /// text host, a key press waits for the text SDL queues behind it: a soft keyboard's keys
    /// are the client's layout, which the host's need not match. A left click on a released
    /// stream engages capture and is not forwarded; other buttons stay with the desktop.
    /// `engage` refuses without pointer or keyboard access.
    fn on_capture_event(&mut self, side: &mut Side, event: Event) {
        if let Event::MouseMotion {
            which,
            x,
            y,
            xrel,
            yrel,
            ..
        } = event
        {
            self.on_mouse_motion(side, which, x, y, xrel, yrel);
            return;
        }
        let Some(cap) = side.capture_mut() else {
            return;
        };
        match event {
            Event::KeyDown {
                scancode: Some(sc),
                repeat,
                ..
            } if self.text_input_on.is_some() && cap.takes_text() => {
                self.typed_key = Some((sc, repeat));
            }
            Event::TextInput { text, .. } => {
                self.typed_key = None;
                cap.on_text(&text);
            }
            Event::KeyDown {
                scancode: Some(sc),
                repeat: true,
                ..
            } => cap.on_key_repeat(sc),
            Event::KeyDown {
                scancode: Some(sc), ..
            } => cap.on_key_down(sc),
            Event::KeyUp {
                scancode: Some(sc), ..
            } => cap.on_key_up(sc),
            Event::MouseButtonDown { mouse_btn, .. } if cap.captured() => {
                cap.on_button_down(mouse_btn);
            }
            Event::MouseButtonDown {
                mouse_btn: sdl3::mouse::MouseButton::Left,
                ..
            } => {
                if cap.engage() {
                    self.capture_on(cap);
                }
            }
            Event::MouseButtonUp { mouse_btn, .. } => cap.on_button_up(mouse_btn),
            Event::MouseWheel { x, y, .. } => cap.on_wheel(x, y),
            _ => {}
        }
    }

    /// The held typed key no text followed: it goes as the key after all.
    pub(super) fn send_typed_key(&mut self, side: &mut Side) {
        let Some((sc, repeat)) = self.typed_key.take() else {
            return;
        };
        if let Some(cap) = side.capture_mut() {
            if repeat {
                cap.on_key_repeat(sc);
            } else {
                cap.on_key_down(sc);
            }
        }
    }

    /// The loop's own events: the panel's mode, the client's monitors, frame wakes, pads.
    fn on_loop_event(&mut self, sides: &mut [Side], event: Event) {
        let streams = || sides.iter().filter_map(|s| s.stream.as_ref());
        let any_stream = streams().next().is_some();
        let screens = streams().any(|st| st.params.shows_screens);
        match event {
            // The panel's rate changed under the window (60 ↔ 165 Hz in the OS
            // settings): no window event fires, and the grid describes the old rate.
            Event::Display {
                display_event: DisplayEvent::CurrentModeChanged | DisplayEvent::DesktopModeChanged,
                display,
                ..
            } if self.window.get_display().is_ok_and(|d| d == display) => {
                self.presenter.retarget_glass(&self.window);
                #[cfg(windows)]
                self.renew_swapchain("display mode changed");
                if let Some(m) = super::shell::native_mode_of(&self.window) {
                    self.native = m;
                }
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    st.relearn_pacer();
                }
                if any_stream {
                    self.clock.relearn_grid(&self.window);
                }
            }
            // A monitor that came back (a TV out of standby) may be ours.
            #[cfg(windows)]
            Event::Display {
                display_event: DisplayEvent::Added,
                ..
            } if !screens => self.renew_swapchain("display added"),
            // A monitor came, went or moved: the screens follow the client's monitors.
            Event::Display {
                display_event: DisplayEvent::Added | DisplayEvent::Removed | DisplayEvent::Moved,
                ..
            } if screens => {
                #[cfg(windows)]
                if matches!(
                    event,
                    Event::Display {
                        display_event: DisplayEvent::Added,
                        ..
                    }
                ) {
                    self.renew_swapchain("display added");
                }
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    if st.params.shows_screens {
                        self.replan_screens(st);
                    }
                }
            }
            // A frame wake only wakes: the frame drain runs this pass either way.
            Event::User { .. } => {}
            other => self.pump.handle_event(other),
        }
    }

    /// The window's own events, for every side. Focus coming back re-engages the capture of
    /// the keyboard's side only.
    fn on_window_event(&mut self, sides: &mut [Side], win_event: WindowEvent) -> Result<()> {
        let any_stream = sides.iter().any(|s| s.stream.is_some());
        match win_event {
            WindowEvent::FocusLost => {
                self.scroll_routing.focus_lost();
                // The compositor may take variable refresh away from an unfocused window.
                if any_stream {
                    self.clock.forget_refresh_verdict();
                }
                for side in sides.iter_mut() {
                    if let Some(cap) = side.capture_mut() {
                        if cap.release(false) {
                            self.capture_off();
                            tracing::info!("focus lost — input released");
                        }
                    }
                }
                // Controllers go with keyboard and mouse. SDL already stops
                // delivering presses here, but nothing zeroed what the host still
                // believes is held — masking flushes it neutral.
                self.focus_lost = true;
            }
            WindowEvent::FocusGained => {
                if any_stream {
                    self.clock.forget_refresh_verdict();
                }
                #[cfg(windows)]
                self.renew_swapchain("focus regained");
                // Unlike capture, the controller mask has no "the user meant it"
                // variant — it only mirrors who owns the pad — so regaining focus
                // always lifts its half.
                self.focus_lost = false;
                self.game_mode = super::shell::game_mode();
                // An auto-release (Alt-Tab) undoes itself; a chord release stays
                // until the user opts in. With the ring up the grab waits for its close.
                let side = &mut sides[keyboard_at(sides, &self.layout)];
                let ring_open = side.ring_was_open;
                if let Some(cap) = side.capture_mut() {
                    if cap.should_reengage() && cap.engage() && !ring_open {
                        self.capture_on(cap);
                        tracing::info!("focus gained — input recaptured");
                    }
                }
            }
            WindowEvent::PixelSizeChanged(..) | WindowEvent::Resized(..) => {
                // A driver that refuses the new size must not end the session.
                // A refused fullscreen swapchain costs the fullscreen, not the
                // stream: fall back to the geometry that was already working.
                // A windowed failure still propagates — no smaller state to fall back to.
                if let Err(e) = self.presenter.recreate_swapchain(&self.window) {
                    if !self.fullscreen || super::pace::device_lost(&e) {
                        return Err(e);
                    }
                    tracing::warn!(
                        error = format!("{e:#}"),
                        "swapchain recreate failed — leaving fullscreen"
                    );
                    self.fullscreen = false;
                    if let Err(e) = self.window.set_fullscreen(false) {
                        tracing::warn!(error = %e, "fullscreen exit failed");
                    }
                    if any_stream {
                        self.clock.forget_refresh_verdict();
                    }
                    return Ok(());
                }
                self.present_sides(|_| FrameInput::Redraw)?;
                // A split, or each stream under Match-window: restamp the debounce. The request
                // fires once `resize_decision`'s DEBOUNCE passes with no further size events,
                // never per drag-frame.
                let split = self.layout.count() > 1;
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    if split || st.params.match_window {
                        st.resize_pending = Some(Instant::now());
                    }
                }
            }
            // Dragged to another monitor: latch grid and VRR verdict belong to
            // the old panel. A 60 Hz-seeded clock must not keep pacing a 144 Hz panel.
            WindowEvent::DisplayChanged(..) => {
                self.presenter.retarget_glass(&self.window);
                #[cfg(windows)]
                self.renew_swapchain("display changed");
                // The next stream asks this display for its mode, not the one at open.
                if let Some(m) = super::shell::native_mode_of(&self.window) {
                    self.native = m;
                }
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    st.relearn_pacer();
                }
                if any_stream {
                    self.clock.relearn_grid(&self.window);
                }
                for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                    // Screen 0 stands for this window's monitor: off the planned one, replan.
                    let moved = self
                        .window
                        .get_display()
                        .is_ok_and(|d| st.screens.first_display() != Some(d));
                    if st.params.shows_screens && moved {
                        self.replan_screens(st);
                    }
                }
            }
            WindowEvent::Exposed => {
                self.present_sides(|_| FrameInput::Redraw)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Release the captured mouse and keyboard, or capture them again.
    pub(super) fn toggle_capture(&mut self, st: &mut StreamState) {
        let Some(cap) = st.capture.as_mut() else {
            return;
        };
        if cap.captured() {
            cap.release(true);
            self.capture_off();
        } else if cap.engage() {
            self.capture_on(cap);
        }
        tracing::info!(captured = cap.captured(), "chord: release/engage");
    }

    /// Flip the mouse model. Applies at once while engaged; a released stream only changes
    /// what the next engage does. In Game Mode nothing flips.
    pub(super) fn toggle_mouse_mode(&mut self, st: &mut StreamState) {
        let Some(cap) = st.capture.as_mut() else {
            return;
        };
        match cap.toggle_desktop() {
            Some(desktop) => {
                if cap.captured() {
                    self.capture_on(cap);
                }
                st.cursor.manual_flip();
                tracing::info!(desktop, "chord: mouse mode");
            }
            None => {
                tracing::info!("chord: mouse mode — Game Mode keeps the mouse captured")
            }
        }
    }

    pub(super) fn toggle_fullscreen(&mut self, stream: Option<&mut StreamState>) {
        self.fullscreen = !self.fullscreen;
        tracing::debug!(fullscreen = self.fullscreen, "fullscreen toggle");
        if stream.is_some() {
            self.clock.forget_refresh_verdict();
        }
        if let Err(e) = self.window.set_fullscreen(self.fullscreen) {
            tracing::warn!(error = %e, fullscreen = self.fullscreen, "fullscreen toggle failed");
        }
    }

    /// The mouse over the stream window: a place in the picture, or deltas. The motion of our
    /// own warp in the desktop model goes nowhere: the host's pointer is there already.
    fn on_mouse_motion(
        &mut self,
        side: &mut Side,
        which: u32,
        x: f32,
        y: f32,
        xrel: f32,
        yrel: f32,
    ) {
        let part = self.part(side.id);
        let Some(st) = side.stream.as_mut() else {
            return;
        };
        let (video, fit) = (st.last_video, st.fit());
        let Some(cap) = st.capture.as_mut() else {
            return;
        };
        let deltas = st.cursor.takes_deltas(cap.desktop(), cap.buttons_held());
        if cap.desktop() && !deltas && st.cursor.is_warp_echo((x, y)) {
            return;
        }
        st.cursor.user_moved(Instant::now());
        let warped = !cap.desktop() && !cap.pinned() && warps_pointer(which);
        if (cap.desktop() && !deltas) || warped {
            // Window position through the placement. Relative mode freezes SDL's own
            // position, so a warp reads where the pointer really is. Before the first
            // decoded frame there is nothing to map onto — dropped, like touch.
            let (x, y) = if warped {
                pointer_in_window(&self.window)
            } else {
                (x, y)
            };
            if let Some(video) = video {
                let (lw, lh) = self.window.size();
                let (pw, ph) = self.window.size_in_pixels();
                let nx = aim::across(x / lw.max(1) as f32, part.x, part.w, pw);
                let ny = aim::across(y / lh.max(1) as f32, part.y, part.h, ph);
                cap.on_motion_abs(finger_to_frame(fit, (part.w, part.h), video, nx, ny));
            }
        } else if st.touch_mouse.leaks(xrel, yrel) {
            // Gaming Mode touch-as-mouse: a leaked position, not a delta — dropped,
            // and said once.
            if st.touch_mouse.take_notice() {
                tracing::warn!(
                    xrel,
                    yrel,
                    "Steam Input is replaying the touchscreen as a mouse — \
                     dropping the leaked positions"
                );
                st.session_notice = Some((
                    pf_l10n::desktop::desktop_notice_steam_touch_mouse().into(),
                    Instant::now(),
                ));
            }
        } else {
            // Only a locked pointer reports the mouse's own counts. A free one reports window
            // coordinates, which a small picture in a large window has too many of.
            let (dx, dy) = match video.filter(|_| deltas) {
                Some(video) => {
                    let (lw, lh) = self.window.size();
                    let (pw, ph) = self.window.size_in_pixels();
                    let density = (pw as f32 / lw.max(1) as f32, ph as f32 / lh.max(1) as f32);
                    motion_to_frame(fit, density, (part.w, part.h), video, (xrel, yrel))
                }
                None => (xrel, yrel),
            };
            cap.on_motion(dx, dy, deltas);
        }
    }

    /// A touchscreen finger event, unpacked for [`Shell::on_finger`].
    fn on_finger_event(&mut self, side: &mut Side, event: Event) {
        let (phase, touch_id, finger_id, x, y, timestamp) = match event {
            Event::FingerDown {
                touch_id,
                finger_id,
                x,
                y,
                timestamp,
                ..
            } => (FingerPhase::Down, touch_id, finger_id, x, y, timestamp),
            Event::FingerMotion {
                touch_id,
                finger_id,
                x,
                y,
                timestamp,
                ..
            } => (FingerPhase::Move, touch_id, finger_id, x, y, timestamp),
            Event::FingerUp {
                touch_id,
                finger_id,
                x,
                y,
                timestamp,
                ..
            } => (FingerPhase::Up, touch_id, finger_id, x, y, timestamp),
            Event::FingerCanceled {
                touch_id,
                finger_id,
                x,
                y,
                timestamp,
                ..
            } => (FingerPhase::Cancel, touch_id, finger_id, x, y, timestamp),
            _ => return,
        };
        self.on_finger(side, phase, touch_id, finger_id, x, y, timestamp);
    }

    /// Touchscreen fingers → the session's touch model. `x`/`y` are window-normalized, and
    /// reach the side's ring and capture normalized to its part. Only DIRECT devices (an
    /// INDIRECT trackpad drives the mouse). A three-finger tap bumps the stats tier.
    #[allow(clippy::too_many_arguments)]
    fn on_finger(
        &mut self,
        side: &mut Side,
        phase: FingerPhase,
        touch_id: u64,
        finger_id: u64,
        x: f32,
        y: f32,
        timestamp: u64,
    ) {
        let stream = &mut side.stream;
        if !is_direct_touch(touch_id) {
            // A finger from a device SDL does not call a touchscreen: ignored, and said
            // once — otherwise "touch arrived and was thrown away" is indistinguishable
            // from "no touch arrived".
            if let (FingerPhase::Down, Some(st)) = (phase, stream.as_mut()) {
                if !st.touch_mouse.indirect_seen {
                    st.touch_mouse.indirect_seen = true;
                    tracing::info!(
                        touch_id,
                        "finger from a non-direct touch device — ignored (a trackpad \
                         drives the mouse)"
                    );
                }
            }
            return;
        }
        if let (FingerPhase::Down, Some(st)) = (phase, stream.as_mut()) {
            if !st.touch_mouse.fingers_seen {
                tracing::info!(
                    touch_id,
                    "first touchscreen finger: direct touch reaches the client"
                );
            }
            st.touch_mouse.fingers_seen = true;
        }
        let part = self.part(side.id);
        let (pw, ph) = self.window.size_in_pixels();
        let (x, y) = (
            aim::across(x, part.x, part.w, pw),
            aim::across(y, part.y, part.h, ph),
        );
        // The lift also reaches the engine, so it never keeps a finger that is gone.
        let ring = ring_finger(&mut self.overlay, side.id, part, phase, x, y);
        if ring && phase != FingerPhase::Up {
            return;
        }
        for act in dispatch_finger(
            phase,
            &self.window,
            part,
            stream,
            finger_id,
            x,
            y,
            timestamp,
        ) {
            on_touch_act(act, side.id, stream, &mut self.overlay);
        }
    }
}

impl Shell {
    /// Whether the pads should be masked: first for window focus or Gaming Mode's overlay, on
    /// every side; then for a released capture of `side`, the keyboard's side. The ring is
    /// another owner; [`Shell::pad_owner_tick`] joins them.
    pub(super) fn ui_wants_mask(&self, side: &Side) -> (bool, bool) {
        // Who owns the pad: capture, window focus, and Gaming Mode's overlay signal.
        // `pad_owner_tick` applies the mask on a change only, so an open QAM does not
        // re-flush the pads every iteration.
        #[cfg(target_os = "linux")]
        let overlay_now = self.overlay_focus.as_ref().is_some_and(|of| of.is_open());
        #[cfg(not(target_os = "linux"))]
        let overlay_now = false;
        // Not applied here: the ring is another owner of this mask, known only in
        // `pad_owner_tick`, which applies the union once.
        let capture = (side.stream.as_ref())
            .and_then(|st| st.capture.as_ref())
            .map(|cap| (cap.can_capture(), cap.captured()));
        (
            crate::route::window_pad_mask(self.focus_lost, overlay_now),
            crate::route::capture_pad_mask(capture),
        )
    }

    /// Drain forwarded cursor shape/state of `side`'s stream and drive the local OS cursor —
    /// only meaningful in the desktop mouse model (capture's relative lock hides it). The
    /// decisions are [`CursorModel`](crate::cursor_model::CursorModel)'s; this gathers
    /// its inputs and performs them. `ring_open` is whether the side's ring is up.
    pub(super) fn cursor_tick(&mut self, st: &mut StreamState, side: SideId, ring_open: bool) {
        let part = self.part(side);
        // Host-framebuffer px → cursor-surface px: the placement scale (physical px per
        // host px) over what the backend scales a cursor by itself, so the pointer is the
        // size it has in the picture, as on Apple. Stretch keeps the shape undistorted.
        let cursor_scale = st.last_video.map_or(1.0, |video| {
            let p = video_fit::place(st.fit(), (part.w, part.h), video);
            p.scale_x.min(p.scale_y) as f32 / cursor_surface_scale(&self.window)
        });
        // Over a further screen's window the host's pointer is in the picture.
        let over_screen = self.over_screen(st);
        if let (Some(chan), Some(c)) = (st.cursor_chan.as_mut(), st.connector.as_ref()) {
            let desktop_active = !over_screen
                && st
                    .capture
                    .as_ref()
                    .is_some_and(|cap| cap.captured() && cap.desktop());
            chan.pump(c, &self.mouse, desktop_active, cursor_scale);
        }
        let hint_state = st.cursor_chan.as_ref().and_then(|ch| ch.state());
        let a = st.cursor.decide(
            &self.cursor_inputs(st, hint_state, ring_open),
            Instant::now(),
        );
        if let (Some(draws), Some(c)) = (a.client_draws, st.connector.as_ref()) {
            let _ = c.set_cursor_render(draws);
        }
        let Some(hs) = hint_state else {
            return;
        };
        let fit = st.fit();
        let mut reappears = false;
        if let (Some(desktop), Some(cap)) = (a.want_desktop, st.capture.as_mut()) {
            if cap.set_desktop(desktop) {
                self.capture_on(cap);
                // Reappear where the host last had the pointer so the hand-back is seamless.
                reappears = cap.desktop();
                tracing::info!(
                    desktop = cap.desktop(),
                    "host cursor hint: mouse model flipped"
                );
            }
        }
        // Gathered again: the flip above changes what the follow reads.
        let inputs = self.cursor_inputs(st, hint_state, ring_open);
        let follows = st.cursor.follow(&inputs, Instant::now());
        if follows || reappears {
            if let (Some(cap), Some(video)) = (st.capture.as_mut(), st.last_video) {
                let at = self.warp_to_host(fit, part, video, (hs.x, hs.y));
                st.cursor.warped(at);
                cap.followed_host((hs.x, hs.y));
            }
        }
    }

    /// What the cursor decisions read: the channel, the capture, SDL's pointer focus, the
    /// ring.
    fn cursor_inputs(
        &self,
        st: &StreamState,
        host: Option<punktfunk_core::quic::CursorState>,
        ring_open: bool,
    ) -> crate::cursor_model::Inputs {
        use crate::cursor_model::{CaptureFacts, HostCursor, Inputs};
        Inputs {
            negotiated: st.connector.is_some()
                && st.cursor_chan.as_ref().is_some_and(|ch| ch.negotiated()),
            host: host.map(|hs| HostCursor {
                relative_hint: hs.relative_hint(),
                visible: hs.visible(),
                pos: (hs.x, hs.y),
            }),
            capture: st.capture.as_ref().map(|cap| CaptureFacts {
                captured: cap.captured(),
                desktop: cap.desktop(),
                buttons_held: cap.buttons_held(),
                pointer: cap.grants() & punktfunk_core::quic::GRANT_POINTER != 0,
                pinned: cap.pinned(),
                last_abs: cap.last_abs(),
            }),
            over_us: self.mouse.focused_window_id() == Some(self.window.id()),
            ring_open,
            video: st.last_video.is_some(),
            rtt: Duration::from_micros(st.connector.as_ref().map_or(0, |c| c.rtt_us().into())),
        }
    }

    /// Put the local cursor on the host's pointer at frame pixel `pos` of the picture placed by
    /// `fit` in `part` of the window. Returns where that is, in window coordinates.
    fn warp_to_host(
        &self,
        fit: VideoFit,
        part: Rect,
        video: (u32, u32),
        pos: (i32, i32),
    ) -> (f32, f32) {
        let (lw, lh) = self.window.size();
        let (pw, ph) = self.window.size_in_pixels();
        // The part in window coordinates: its size, and where it starts.
        let logical = (part.w * lw / pw.max(1), part.h * lh / ph.max(1));
        let ox = (part.x * lw / pw.max(1)) as f32;
        let oy = (part.y * lh / ph.max(1)) as f32;
        let surface = (part.w, part.h);
        let (wx, wy) = content_to_window(fit, logical, surface, video, pos.0, pos.1);
        let at = (wx + ox, wy + oy);
        self.mouse.warp_mouse_in_window(&self.window, at.0, at.1);
        at
    }

    /// SDL text input tracks the editing of `side`'s console, the ring's Keyboard slot (IME /
    /// Steam OSK) and Steam's keyboard opened from Steam, edge-wise. A password field starts it
    /// as a hidden password, so an IME neither shows nor learns it ([`text_input_want`]). The
    /// IME's candidate window follows the console's field, set only when it moved.
    pub(super) fn text_input_tick(&mut self, side: SideId) {
        let part = self.part(side);
        let overlay = self.overlay.as_ref();
        let ti = self.sdl_video.text_input();
        if let Some((field, caret)) = overlay.and_then(|o| o.text_input_area(side)) {
            // The console's field is in its part's pixels.
            let (dx, dy) = (part.x as i32, part.y as i32);
            let field = sdl3::rect::Rect::new(
                field.x() + dx,
                field.y() + dy,
                field.width(),
                field.height(),
            );
            let caret = caret + dx;
            let area = area_in_window(
                field,
                caret,
                self.window.size_in_pixels(),
                self.window.size(),
            );
            if ti.rect(&self.window).ok() != Some(area) {
                ti.set_rect(&self.window, area.0, area.1);
            }
        }
        #[cfg(target_os = "linux")]
        let following = self
            .overlay_focus
            .as_ref()
            .is_some_and(|of| of.steam_keyboard());
        #[cfg(not(target_os = "linux"))]
        let following = false;
        let want = text_input_want(
            self.ring_keyboard.is_some(),
            overlay.is_some_and(|o| o.text_input_active(side)),
            following,
            overlay.is_some_and(|o| o.text_input_secure(side)),
            steam_keyboard,
        );
        if want == self.text_input_on {
            return;
        }
        if self.text_input_on.is_some() {
            ti.stop(&self.window);
        }
        self.text_input_on = want;
        match want {
            Some(TextWant::Asked(false)) => ti.start(&self.window),
            Some(TextWant::Asked(true)) => {
                let hidden = TextInputOptions {
                    input_type: Some(TextInputType::PasswordHidden),
                    autocorrect: Some(false),
                    multiline: Some(false),
                    ..TextInputOptions::default()
                };
                if let Err(e) = ti.start_with_options(&self.window, hidden) {
                    // Nothing types into the field but the console's tray.
                    tracing::warn!(error = %e, "password text input did not start");
                }
            }
            // SDL would ask Steam for another keyboard: start with its screen keyboard off.
            Some(TextWant::Following) => {
                sdl3::hint::set(SCREEN_KEYBOARD, "0");
                ti.start(&self.window);
                // SAFETY: a NUL-terminated name SDL reads during the call and does not keep.
                unsafe { sdl3::sys::hints::SDL_ResetHint(SCREEN_KEYBOARD_C.as_ptr()) };
            }
            None => {}
        }
    }

    /// Who owns each side's pads: what their shortcuts fire, the ring, the mask, and a title
    /// playing here, which takes them from that side's console. Each gate names its side.
    /// `want_mask_ui` is [`Shell::ui_wants_mask`] of the keyboard's side, from before the pump
    /// tick: its window half masks every side, its capture half only the keyboard's.
    pub(super) fn pad_owner_tick(&mut self, sides: &mut [Side], want_mask_ui: (bool, bool)) {
        let (window_mask, capture_mask) = want_mask_ui;
        let kb = keyboard_at(sides, &self.layout);
        // The worker reads the pads' shortcuts before the mask: the exit chord still works
        // with input released or the ring up. A side the window closed takes none.
        while let Ok((side, pad, action, phase)) = self.shortcut_rx.try_recv() {
            if let Some(i) = sides.iter().position(|s| s.id == side) {
                self.fire_action(&mut sides[i], Some(pad), &action, phase);
            }
        }
        for (i, side) in sides.iter_mut().enumerate() {
            // A pad the console holds open is shared with the game, and a second writer fights
            // it for rumble and lights: closed while the title plays here.
            let let_go = self.browse
                && side.stream.is_none()
                && (self.overlay.as_ref()).is_some_and(|o| o.playing_here(side.id));
            if let_go != side.let_go {
                side.let_go = let_go;
                self.gamepad.set_menu_mode(side.id, !let_go);
            }
            // While a launch hold covers the stream, nothing reaches the host: not a further
            // screen's pointer, not a shortcut's or the ring's press. The ring or a map alone
            // masks nothing here.
            let hold = (self.overlay.as_ref()).is_some_and(|o| o.holds_stream(side.id));
            if let Some(c) = side.stream.as_ref().and_then(|st| st.connector.as_ref()) {
                c.set_input_masked(hold);
            }
            // While the ring is up, or the console holds a launch over the live stream, the
            // side's pads belong to the overlay: masked off the wire, polled into menu events.
            // The three gates that keep pad input off client UI flip together.
            let ring_open = side.stream.is_some() && self.overlay_holds(side.id);
            if ring_open != side.ring_was_open {
                side.ring_was_open = ring_open;
                self.gamepad.set_ring_nav(side.id, ring_open);
                if !ring_open {
                    side.ring_opener = None;
                }
                // The ring eats every pointer event, so a button already down would stay
                // pressed on the host without a flush. It also needs a pointer to aim with:
                // under a lock the cursor is hidden and every event carries the position the
                // lock froze, so capture hands the local one back while it is up.
                if let Some(cap) = side.capture_mut() {
                    if ring_open {
                        cap.flush_held();
                    }
                    if cap.captured() {
                        if ring_open {
                            self.capture_off();
                        } else {
                            self.capture_on(cap);
                        }
                    }
                }
            }
            // One owner for the mask: any gate that wants the pads keeps them masked.
            let mask = crate::route::side_pad_mask(window_mask, capture_mask, i == kb, ring_open);
            if mask != side.mask_applied {
                side.mask_applied = mask;
                self.gamepad.set_masked(side.id, mask);
            }
        }
        self.let_go = sides.iter().all(|side| side.let_go);
        if sides.iter().any(|side| side.ring_was_open) {
            self.menu_tick(sides, true);
        }
    }

    /// Each controller's menu events go to its own side: an open map hears only its opener,
    /// and ☰ on a console or OK on its chip opens it ([`Shell::map_menu`]). Then to the ring while it is up, else
    /// to the console while no stream is engaged there (a connect in flight included, so B can
    /// cancel the dial), whose detent goes back to that side's pads. `ring_first`: the ring's
    /// pass, where a side with both hears the ring. A side with neither drops the event. A
    /// controller with no side picks one in the compact map.
    pub(super) fn menu_tick(&mut self, sides: &[Side], ring_first: bool) {
        while let Ok(ev) = self.menu_rx.try_recv() {
            let Some(id) = ev.side else {
                self.sideless_menu_event(ev);
                continue;
            };
            let Some(side) = sides.iter().find(|s| s.id == id) else {
                continue;
            };
            let console = self.browse && !side.engaged();
            if self.map_menu(id, console, &ev) {
                continue;
            }
            let Some(o) = self.overlay.as_mut() else {
                continue;
            };
            match menu_taker(side.ring_was_open, console, ring_first) {
                Some(MenuTaker::Ring) => {
                    o.handle_menu(id, ev.event);
                }
                Some(MenuTaker::Console) => {
                    let feel = o.handle_menu(id, ev.event);
                    // The console knows who acts from its last frame: this press may be another's.
                    let asked = o.map_asked(id).is_some();
                    if let Some(feel) = feel {
                        self.gamepad.feel(id, feel);
                    }
                    if asked {
                        self.open_map(id, Who::Pad(ev.pad));
                    }
                }
                None => {}
            }
        }
    }
}

/// Who on a side hears a controller's menu event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuTaker {
    /// The ring, or a launch the console holds over the stream. No detent goes back.
    Ring,
    /// The console, whose detent goes back to the side's pads.
    Console,
}

/// The side's ring if it is up and this is the ring's pass or the console hears none, else its
/// console if no stream is engaged there in browse mode (`console`), else nobody.
fn menu_taker(ring: bool, console: bool, ring_first: bool) -> Option<MenuTaker> {
    match (ring, console) {
        (true, false) => Some(MenuTaker::Ring),
        (true, true) if ring_first => Some(MenuTaker::Ring),
        (_, true) => Some(MenuTaker::Console),
        (false, false) => None,
    }
}

/// Why SDL text input is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextWant {
    /// The console's field or the ring's Keyboard slot asked; `true` for a password.
    Asked(bool),
    /// Steam's keyboard is up, opened from Steam: SDL follows it and opens none.
    Following,
}

/// SDL's screen keyboard hint, which [`Shell::text_input_tick`] turns off for one start.
const SCREEN_KEYBOARD: &str = "SDL_ENABLE_SCREEN_KEYBOARD";
const SCREEN_KEYBOARD_C: &std::ffi::CStr = c"SDL_ENABLE_SCREEN_KEYBOARD";

/// SDL text input as it should stand, `None` off. The ring's Keyboard slot types to the host
/// and is never a password. SDL hands a field to Steam's keyboard with no password mode, so a
/// password asks for none there and the console's tray types it.
fn text_input_want(
    ring: bool,
    editing: bool,
    following: bool,
    secure: bool,
    steam: impl FnOnce() -> bool,
) -> Option<TextWant> {
    let secure = secure && !ring;
    if (ring || editing) && !(secure && steam()) {
        Some(TextWant::Asked(secure))
    } else {
        following.then_some(TextWant::Following)
    }
}

/// The side whose ring holds the Keyboard slot on, after `side`'s ring presses it: the same
/// side turns it off, another side takes it.
pub(super) fn ring_keyboard_pressed(on: Option<SideId>, side: SideId) -> Option<SideId> {
    (on != Some(side)).then_some(side)
}

/// The side whose ring holds the Keyboard slot on, after `side`'s stream ends or `side` closes.
pub(super) fn ring_keyboard_ended(on: Option<SideId>, side: SideId) -> Option<SideId> {
    on.filter(|&on| on != side)
}

/// The overlay's text area, swapchain pixels, in window coordinates: what SDL places the
/// input method's windows by.
fn area_in_window(
    field: sdl3::rect::Rect,
    caret: i32,
    (pw, ph): (u32, u32),
    (lw, lh): (u32, u32),
) -> (sdl3::rect::Rect, i32) {
    let sx = lw as f32 / pw.max(1) as f32;
    let sy = lh as f32 / ph.max(1) as f32;
    let at = |v: i32, s: f32| (v as f32 * s).round() as i32;
    let len = |v: u32, s: f32| (v as f32 * s).round() as u32;
    let rect = sdl3::rect::Rect::new(
        at(field.x(), sx),
        at(field.y(), sy),
        len(field.width(), sx),
        len(field.height(), sy),
    );
    (rect, at(caret, sx))
}

/// SDL opens Steam's keyboard for text input: Steam sets this for a game it starts in Big
/// Picture or Game Mode (SDL 3.4).
fn steam_keyboard() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        sdl3::hint::get("SDL_ENABLE_STEAM_SCREEN_KEYBOARD")
            .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
    })
}

/// What [`route`] knows of an SDL event. A key without a scancode is the pump's; `chord` is a
/// first press that fired a keyboard shortcut.
fn kind_of(event: &Event, chord: bool) -> Kind {
    match event {
        Event::Quit { .. } => Kind::Quit,
        Event::Window { win_event, .. } => match win_event {
            WindowEvent::CloseRequested => Kind::Close,
            WindowEvent::FocusLost | WindowEvent::FocusGained => Kind::Focus,
            _ => Kind::Window,
        },
        Event::KeyDown {
            scancode: Some(_),
            repeat: true,
            ..
        } => Kind::KeyRepeat,
        Event::KeyDown {
            scancode: Some(sc), ..
        } => Kind::Key {
            chord,
            super_key: matches!(sc, Scancode::LGui | Scancode::RGui),
        },
        Event::KeyUp {
            scancode: Some(_), ..
        } => Kind::KeyUp,
        Event::MouseButtonDown { .. } | Event::MouseButtonUp { .. } => Kind::Button,
        Event::MouseMotion { .. } => Kind::Motion,
        Event::MouseWheel { .. } => Kind::Wheel,
        Event::TextInput { .. } => Kind::Text,
        Event::FingerDown { .. }
        | Event::FingerMotion { .. }
        | Event::FingerUp { .. }
        | Event::FingerCanceled { .. } => Kind::Finger,
        _ => Kind::Other,
    }
}

/// One SDL mouse/touch event as the overlay wants it: swapchain pixels. `None` for
/// events the console cannot use.
///
/// Two conversions: mouse positions are window (logical) coordinates; fingers arrive
/// window-normalized (0..1). Mixing them puts every click off by the display scale.
/// Only DIRECT touch devices; an indirect trackpad already drives the mouse.
pub(super) fn overlay_pointer(event: &Event, window: &sdl3::video::Window) -> Option<PointerInput> {
    // SDL's mouse id on mouse events synthesized from a touch (`SDL_TOUCH_MOUSEID`, all
    // bits set; the sdl3 events carry `which` as a bare `u32`). The finger arms already
    // forward the real touch; the synthesized twin would land every tap twice.
    const TOUCH_MOUSEID: u32 = u32::MAX;
    let (pw, ph) = window.size_in_pixels();
    let (lw, lh) = window.size();
    // Logical → physical. A zero-sized window (minimized) would divide by zero.
    let sx = pw as f32 / lw.max(1) as f32;
    let sy = ph as f32 / lh.max(1) as f32;
    let button = |b: sdl3::mouse::MouseButton| match b {
        sdl3::mouse::MouseButton::Left => Some(PointerButton::Primary),
        sdl3::mouse::MouseButton::Right => Some(PointerButton::Secondary),
        _ => None,
    };
    Some(match event {
        Event::MouseMotion { which, x, y, .. } if *which != TOUCH_MOUSEID => PointerInput::Move {
            x: x * sx,
            y: y * sy,
        },
        Event::MouseButtonDown {
            which,
            mouse_btn,
            x,
            y,
            ..
        } if *which != TOUCH_MOUSEID => PointerInput::Down {
            x: x * sx,
            y: y * sy,
            button: button(*mouse_btn)?,
            touch: false,
        },
        Event::MouseButtonUp {
            which,
            mouse_btn,
            x,
            y,
            ..
        } if *which != TOUCH_MOUSEID => PointerInput::Up {
            x: x * sx,
            y: y * sy,
            button: button(*mouse_btn)?,
        },
        Event::MouseWheel {
            y,
            mouse_x,
            mouse_y,
            ..
        } => PointerInput::Wheel {
            x: mouse_x * sx,
            y: mouse_y * sy,
            dy: *y,
        },
        Event::FingerDown { touch_id, x, y, .. } if is_direct_touch(*touch_id) => {
            PointerInput::Down {
                x: x * pw as f32,
                y: y * ph as f32,
                button: PointerButton::Primary,
                touch: true,
            }
        }
        Event::FingerMotion { touch_id, x, y, .. } if is_direct_touch(*touch_id) => {
            PointerInput::Move {
                x: x * pw as f32,
                y: y * ph as f32,
            }
        }
        Event::FingerUp { touch_id, x, y, .. } if is_direct_touch(*touch_id) => PointerInput::Up {
            x: x * pw as f32,
            y: y * ph as f32,
            button: PointerButton::Primary,
        },
        // The pointer left the window mid-press: drop the press rather than let a release
        // that never comes leave a widget armed forever.
        Event::Window {
            win_event: WindowEvent::MouseLeave,
            ..
        } => PointerInput::Cancel,
        _ => return None,
    })
}

/// `input` in the own pixels of `part`, a side's part of the window.
fn in_part(input: PointerInput, part: Rect) -> PointerInput {
    let (dx, dy) = (part.x as f32, part.y as f32);
    match input {
        PointerInput::Move { x, y } => PointerInput::Move {
            x: x - dx,
            y: y - dy,
        },
        PointerInput::Down {
            x,
            y,
            button,
            touch,
        } => PointerInput::Down {
            x: x - dx,
            y: y - dy,
            button,
            touch,
        },
        PointerInput::Up { x, y, button } => PointerInput::Up {
            x: x - dx,
            y: y - dy,
            button,
        },
        PointerInput::Wheel { x, y, dy: wheel } => PointerInput::Wheel {
            x: x - dx,
            y: y - dy,
            dy: wheel,
        },
        PointerInput::Cancel => PointerInput::Cancel,
    }
}

/// Every touch device SDL sees, as `(id, kind, name)` — logged at connect. Under
/// gamescope this is the tell for whether Steam Input hands the touchscreen through.
pub(super) fn touch_devices() -> Vec<(u64, &'static str, String)> {
    use sdl3::sys::stdinc::SDL_free;
    use sdl3::sys::touch::{
        SDL_GetTouchDeviceName, SDL_GetTouchDeviceType, SDL_GetTouchDevices, SDL_TouchDeviceType,
    };
    let kind = |t: SDL_TouchDeviceType| {
        if t == SDL_TouchDeviceType::DIRECT {
            "direct"
        } else if t == SDL_TouchDeviceType::INDIRECT_ABSOLUTE {
            "indirect-absolute"
        } else if t == SDL_TouchDeviceType::INDIRECT_RELATIVE {
            "indirect-relative"
        } else {
            "invalid"
        }
    };
    let mut n: std::ffi::c_int = 0;
    // SAFETY: SDL hands back an array it owns (freed here once read, and never touched
    // after) and names it owns (copied out before the free, never kept); a null array or
    // name is checked before use.
    unsafe {
        let ids = SDL_GetTouchDevices(&mut n);
        if ids.is_null() {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(ids, usize::try_from(n).unwrap_or(0))
            .iter()
            .map(|id| {
                let name = SDL_GetTouchDeviceName(*id);
                let name = if name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(name)
                        .to_string_lossy()
                        .into_owned()
                };
                (id.0, kind(SDL_GetTouchDeviceType(*id)), name)
            })
            .collect();
        SDL_free(ids.cast());
        out
    }
}

/// Is this SDL touch device a real touchscreen (DIRECT, window-relative)? Trackpads
/// report INDIRECT and drive the mouse — their finger events must not be forwarded
/// as touch passthrough. An unknown/invalid id reads as not-direct.
pub(super) fn is_direct_touch(touch_id: u64) -> bool {
    use sdl3::sys::touch::{SDL_GetTouchDeviceType, SDL_TouchDeviceType, SDL_TouchID};
    // SAFETY: `SDL_GetTouchDeviceType` is a query on an id SDL issued; the TouchID
    // wrapper is a newtype over that id and does not take ownership of any handle.
    unsafe { SDL_GetTouchDeviceType(SDL_TouchID(touch_id)) == SDL_TouchDeviceType::DIRECT }
}

/// Does this mouse move by compositor warps? Xwayland posts a warp with no relative part on
/// its absolute `xwayland-pointer:N`; a real mouse arrives on `xwayland-relative-pointer:N`.
/// gamescope warps for the Steam Frame's laser and touch-as-mouse, and SDL's relative mode
/// turns those positions into deltas that drift off the spot.
pub(super) fn warps_pointer(which: u32) -> bool {
    use sdl3::sys::mouse::{SDL_GetMouseNameForID, SDL_MouseID};
    // SAFETY: a query on an id SDL issued; the name is SDL's, read here and never kept, and
    // a null name is checked before use.
    let name = unsafe {
        let name = SDL_GetMouseNameForID(SDL_MouseID(which));
        if name.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(name).to_bytes()
    };
    is_warp_device(name)
}

fn is_warp_device(name: &[u8]) -> bool {
    name.starts_with(b"xwayland-pointer:")
}

/// The real pointer in logical window coordinates: the global state asks the server.
pub(super) fn pointer_in_window(window: &sdl3::video::Window) -> (f32, f32) {
    let (mut gx, mut gy) = (0.0f32, 0.0f32);
    // SAFETY: SDL writes two floats through pointers to live locals.
    unsafe { sdl3::sys::mouse::SDL_GetGlobalMouseState(&mut gx, &mut gy) };
    let (wx, wy) = window.position();
    (gx - wx as f32, gy - wy as f32)
}

/// Route one SDL touchscreen finger into the session's [`Capture`]. `x`/`y` (0..1) are
/// normalized to the side's `part` of the window, and `timestamp` is in nanoseconds; the
/// dispatcher adds the part's size and the frame position under the stream's fit (pointer +
/// passthrough). Down/Move before the first decoded frame are dropped; a lift or cancel
/// always dispatches so it can release a held contact.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_finger(
    phase: FingerPhase,
    window: &sdl3::video::Window,
    part: Rect,
    stream: &mut Option<StreamState>,
    finger_id: u64,
    x: f32,
    y: f32,
    timestamp: u64,
) -> Vec<Act> {
    let Some(st) = stream.as_mut() else {
        return Vec::new();
    };
    let (pw, ph) = (part.w, part.h);
    let fit = st.fit();
    let abs = match st.last_video {
        Some(video) => finger_to_frame(fit, (pw, ph), video, x, y),
        None if matches!(phase, FingerPhase::Up | FingerPhase::Cancel) => Abs {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        },
        None => return Vec::new(),
    };
    let Some(cap) = st.capture.as_mut() else {
        return Vec::new();
    };
    cap.set_touch_view((pw, ph), window.display_scale());
    cap.dispatch_finger(phase, finger_id, x, y, abs, timestamp)
}

/// Three-finger tap bumps the stats tier; a two-finger twist turns the quick-action ring of
/// `side`.
pub(super) fn on_touch_act(
    act: Act,
    side: SideId,
    stream: &mut Option<StreamState>,
    overlay: &mut Option<Box<dyn Overlay>>,
) {
    let input = match act {
        Act::CycleStats => return bump_stats_tier(stream),
        Act::Dial {
            progress,
            clockwise,
            x,
            y,
        } => RingInput::Turn {
            progress,
            clockwise,
            x,
            y,
        },
        Act::DialCommit => RingInput::Commit,
        Act::DialCancel => RingInput::Cancel,
        _ => return,
    };
    if let Some(o) = overlay.as_mut() {
        o.ring_input(side, input);
    }
}

/// A touchscreen finger while the ring of `side` is up goes to the ring as a pointer, not the
/// gesture engine. `x`/`y` are normalized to the side's `part`. Returns true when the ring took
/// it; a cancel is the engine's alone.
pub(super) fn ring_finger(
    overlay: &mut Option<Box<dyn Overlay>>,
    side: SideId,
    part: Rect,
    phase: FingerPhase,
    x: f32,
    y: f32,
) -> bool {
    let Some(o) = overlay.as_mut().filter(|o| o.ring_open(side)) else {
        return false;
    };
    let (x, y) = (x * part.w as f32, y * part.h as f32);
    let input = match phase {
        FingerPhase::Cancel => return false,
        FingerPhase::Down => PointerInput::Down {
            x,
            y,
            button: PointerButton::Primary,
            touch: true,
        },
        FingerPhase::Move => PointerInput::Move { x, y },
        FingerPhase::Up => PointerInput::Up {
            x,
            y,
            button: PointerButton::Primary,
        },
    };
    o.handle_pointer(side, input);
    true
}

/// Window-normalized position → frame pixel, with the frame size as the wire extent.
/// Same placement as the blit; a finger in a bar or on a cropped edge clamps onto the
/// visible frame.
pub(super) fn finger_to_frame(
    fit: VideoFit,
    surface: (u32, u32),
    video: (u32, u32),
    x: f32,
    y: f32,
) -> Abs {
    let p = video_fit::place(fit, surface, video);
    let (fx, fy) = p.to_frame(
        f64::from(x) * f64::from(surface.0),
        f64::from(y) * f64::from(surface.1),
    );
    Abs {
        x: fx.round() as i32,
        y: fy.round() as i32,
        w: video.0,
        h: video.1,
    }
}

/// A motion in logical window coordinates as frame pixels, under [`finger_to_frame`]'s placement.
/// `density` is physical pixels per logical one. Past the picture's edge it goes on.
fn motion_to_frame(
    fit: VideoFit,
    density: (f32, f32),
    surface: (u32, u32),
    video: (u32, u32),
    (dx, dy): (f32, f32),
) -> (f32, f32) {
    let p = video_fit::place(fit, surface, video);
    let along = |d: f32, density: f32, scale: f64| (f64::from(d * density) / scale) as f32;
    (
        along(dx, density.0, p.scale_x),
        along(dy, density.1, p.scale_y),
    )
}

/// Inverse of [`finger_to_frame`] for the reappear warp: a host-frame pixel → logical
/// window coordinates (what `warp_mouse_in_window` takes). Coordinates outside the
/// visible frame clamp onto it.
pub(super) fn content_to_window(
    fit: VideoFit,
    logical: (u32, u32),
    surface: (u32, u32),
    video: (u32, u32),
    x: i32,
    y: i32,
) -> (f32, f32) {
    let p = video_fit::place(fit, surface, video);
    let (px, py) = p.to_view(f64::from(x), f64::from(y));
    // Physical → logical (HiDPI): the window's logical size over its pixel size.
    let lx = px * f64::from(logical.0) / f64::from(surface.0.max(1));
    let ly = py * f64::from(logical.1) / f64::from(surface.1.max(1));
    (lx as f32, ly as f32)
}

/// The scale the backend applies to a custom cursor surface on its own. Wayland applies the
/// display scale: SDL 3.4 hands the compositor the bitmap's pixel size as a surface-local
/// viewport destination. X11 and Windows show the surface at 1:1 physical pixels.
///
/// `SDL_GetWindowDisplayScale` returns `0.0` when it cannot resolve the display; dividing by 0
/// would blow the cursor up to nothing usable.
pub(super) fn cursor_surface_scale(window: &sdl3::video::Window) -> f32 {
    if window.subsystem().current_video_driver() != "wayland" {
        return 1.0;
    }
    let scale = window.display_scale();
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ring's pass hands a side's menu event to its ring, the console's pass to its console
    /// while nothing is engaged there, and either pass to the only one listening.
    #[test]
    fn a_menu_event_goes_to_the_ring_or_the_console_of_its_side() {
        use MenuTaker::*;
        // (ring up, console hears, ring's pass) -> taker
        let rows = [
            ((true, false, true), Some(Ring)),
            ((true, false, false), Some(Ring)),
            ((true, true, true), Some(Ring)),
            ((true, true, false), Some(Console)),
            ((false, true, true), Some(Console)),
            ((false, true, false), Some(Console)),
            ((false, false, true), None),
            ((false, false, false), None),
        ];
        for ((ring, console, ring_first), want) in rows {
            assert_eq!(
                menu_taker(ring, console, ring_first),
                want,
                "ring {ring}, console {console}, ring's pass {ring_first}"
            );
        }
    }

    /// Only Xwayland's absolute pointer carries warps; its relative and gesture siblings
    /// and every real device keep the capture model's deltas.
    #[test]
    fn only_the_xwayland_absolute_pointer_is_placed() {
        assert!(is_warp_device(b"xwayland-pointer:13"));
        assert!(!is_warp_device(b"xwayland-relative-pointer:13"));
        assert!(!is_warp_device(b"xwayland-pointer-gestures:13"));
        assert!(!is_warp_device(b"Logitech USB Receiver"));
    }

    /// A drag moves the host's pointer as far as the picture moved under the local one.
    #[test]
    fn a_free_pointers_motion_is_priced_in_frame_pixels() {
        let video = (1920, 1080);
        let moved = |density, surface| {
            motion_to_frame(VideoFit::Fit, density, surface, video, (30.0, -12.0))
        };
        assert_eq!(moved((1.0, 1.0), video), (30.0, -12.0));
        assert_eq!(moved((1.0, 1.0), (3840, 2160)), (15.0, -6.0));
        // 4K at 200 %: SDL reports logical coordinates.
        assert_eq!(moved((2.0, 2.0), (3840, 2160)), (30.0, -12.0));
    }

    #[test]
    fn content_to_window_inverts_the_letterbox() {
        // 1920×1080 video letterboxed in a 1600×1200 (4:3) window at 2× HiDPI: scale =
        // 1600/1920, dh = 900, oy = 150 (physical).
        let logical = (800u32, 600u32);
        let surface = (1600u32, 1200u32);
        let video = (1920u32, 1080u32);
        let (wx, wy) = content_to_window(VideoFit::Fit, logical, surface, video, 960, 540);
        assert!((wx - 400.0).abs() < 1.0, "wx = {wx}");
        assert!((wy - 300.0).abs() < 1.0, "wy = {wy}");
        // Roundtrip: normalized window pos → the same host frame pixel.
        let (nx, ny) = (wx / logical.0 as f32, wy / logical.1 as f32);
        let abs = finger_to_frame(VideoFit::Fit, surface, video, nx, ny);
        assert_eq!((abs.w, abs.h), video);
        assert!((abs.x - 960).abs() <= 1, "x = {}", abs.x);
        assert!((abs.y - 540).abs() <= 1, "y = {}", abs.y);
        // Out-of-range host coords clamp onto the video, never the bars.
        let (_, wy_clamped) = content_to_window(VideoFit::Fit, logical, surface, video, 0, 10_000);
        assert!(wy_clamped <= 300.0 + 225.0 + 1.0, "wy = {wy_clamped}"); // ≤ bottom of content
    }

    #[test]
    fn crop_maps_the_window_onto_the_visible_frame() {
        // 1920×1080 cropped into a 3216×1440 phone-shaped window: sides full, the top
        // and bottom ~110 frame rows cut. The window's top edge is frame row ~110.
        let surface = (3216, 1440);
        let video = (1920, 1080);
        let top = finger_to_frame(VideoFit::Crop, surface, video, 0.0, 0.0);
        assert_eq!((top.x, top.y, top.w, top.h), (0, 110, 1920, 1080));
        let corner = finger_to_frame(VideoFit::Crop, surface, video, 1.0, 1.0);
        assert_eq!((corner.x, corner.y), (1920, 970));
        // Stretch reaches every frame edge from every window edge.
        let s = finger_to_frame(VideoFit::Stretch, surface, video, 1.0, 1.0);
        assert_eq!((s.x, s.y), (1920, 1080));
    }

    fn frame_at(fit: VideoFit, surface: (u32, u32), x: f32, y: f32) -> (i32, i32, u32, u32) {
        let a = finger_to_frame(fit, surface, (1920, 1080), x, y);
        (a.x, a.y, a.w, a.h)
    }

    #[test]
    fn finger_maps_across_a_perfectly_filled_surface() {
        // Video exactly fills the window: normalized finger maps straight through.
        let s = (1920, 1080);
        assert_eq!(frame_at(VideoFit::Fit, s, 0.0, 0.0), (0, 0, 1920, 1080));
        assert_eq!(
            frame_at(VideoFit::Fit, s, 1.0, 1.0),
            (1920, 1080, 1920, 1080)
        );
        assert_eq!(frame_at(VideoFit::Fit, s, 0.5, 0.5), (960, 540, 1920, 1080));
    }

    #[test]
    fn finger_rebases_onto_the_letterboxed_frame() {
        // 16:9 video in 16:10 glass (1280×800) letterboxes: the picture is 1280×720,
        // centered with 40px bars. A finger in the top bar clamps to the frame's top edge.
        let s = (1280, 800);
        assert_eq!(frame_at(VideoFit::Fit, s, 0.5, 0.5), (960, 540, 1920, 1080));
        // y=0.01 → window pixel 8, above the 40px bar → clamps to frame top (0).
        assert_eq!(frame_at(VideoFit::Fit, s, 0.5, 0.01), (960, 0, 1920, 1080));
        assert_eq!(
            frame_at(VideoFit::Fit, s, 1.0, 1.0),
            (1920, 1080, 1920, 1080)
        );
    }

    /// A password field starts hidden text input, and none where Steam's keyboard would show
    /// it. The ring's slot stays plain text. A keyboard Steam opened itself is followed.
    #[test]
    fn a_password_starts_hidden_text_input_or_none_under_steam() {
        use TextWant::{Asked, Following};
        let steam = || true;
        let elsewhere = || false;
        assert_eq!(text_input_want(false, false, false, false, steam), None);
        assert_eq!(
            text_input_want(false, true, false, false, steam),
            Some(Asked(false))
        );
        assert_eq!(
            text_input_want(false, true, false, true, elsewhere),
            Some(Asked(true))
        );
        assert_eq!(text_input_want(false, true, false, true, steam), None);
        assert_eq!(
            text_input_want(true, false, false, true, steam),
            Some(Asked(false))
        );
        // Steam's keyboard opened from Steam: followed, unless something asked first.
        assert_eq!(
            text_input_want(false, false, true, false, steam),
            Some(Following)
        );
        assert_eq!(
            text_input_want(true, false, true, false, steam),
            Some(Asked(false))
        );
        assert_eq!(
            text_input_want(false, true, true, true, steam),
            Some(Following)
        );
    }

    /// The ring's Keyboard slot belongs to the side that turned it on: only that side's stream
    /// end or close turns it off, and another side's press moves it there.
    #[test]
    fn the_ring_keyboard_belongs_to_the_side_that_asked() {
        let mut sides = pf_client_core::sides::Sides::new(4);
        let a = sides.keyboard();
        let b = sides.open(pf_client_core::sides::Who::Keyboard).unwrap();
        #[rustfmt::skip]
        let pressed = [
            ("a press turns it on for its side", None, b, Some(b)),
            ("a second press of the same side turns it off", Some(b), b, None),
            ("another side's press moves it there", Some(b), a, Some(a)),
        ];
        for (name, on, side, want) in pressed {
            assert_eq!(ring_keyboard_pressed(on, side), want, "{name}");
        }
        #[rustfmt::skip]
        let ended = [
            ("its side's end turns it off", Some(b), b, None),
            ("another side's end leaves it on", Some(b), a, Some(b)),
            ("an end with it off leaves it off", None, a, None),
        ];
        for (name, on, side, want) in ended {
            assert_eq!(ring_keyboard_ended(on, side), want, "{name}");
        }
    }

    /// At 200 % a field drawn in swapchain pixels lands at half those numbers in window units.
    #[test]
    fn the_text_area_reaches_sdl_in_window_units() {
        let field = sdl3::rect::Rect::new(400, 300, 800, 104);
        let (at, caret) = area_in_window(field, 700, (2560, 1600), (1280, 800));
        assert_eq!(at, sdl3::rect::Rect::new(200, 150, 400, 52));
        assert_eq!(caret, 350);
    }
}
