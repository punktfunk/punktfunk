//! A parent's commands for a `--ctl-stdin` session ([`pf_client_core::session_control`]):
//! run on the stream this process was started for, and answered with the `state` line.

use super::pace::render_osd;
use super::*;
use pf_client_core::session_control::{Command, ModeSpec, Reason, Received, Rejected, State};

/// What the control channel keeps between passes.
#[derive(Default)]
pub(super) struct Control {
    /// Commands read before the stream was connected, in order.
    held: Vec<Received>,
    /// The `state` line last written.
    told: Option<State>,
    /// A mode ask the host has not answered: its line, then the live mode and the host's
    /// refusal count as the ask went out.
    asked: Option<(String, Mode, u32)>,
}

impl Shell {
    /// The shell's commands to its console. `yield` ends it for a link's question, unless a
    /// stream runs: that window then says so, since the shell's is behind it. The end of the
    /// pipe, a quit without a line, ends nothing: the console outlives its shell.
    pub(super) fn console_tick(&mut self, sides: &mut [Side]) -> ControlFlow<Outcome> {
        let mut yields = false;
        for r in self.opts.control.iter().flat_map(|c| c.try_iter()) {
            match r.command {
                Command::Quit if r.line.is_empty() => {}
                Command::Quit => {
                    for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                        st.request_quit();
                    }
                    return ControlFlow::Break(Outcome::Ended(None));
                }
                Command::Yield => yields = true,
                _ => {
                    let detail = "the console reads quit and yield alone";
                    let rejected = Rejected::new(&r.line, Reason::Unavailable, detail);
                    emit(SessionLine::Rejected(&rejected));
                }
            }
        }
        let mut streams = sides
            .iter_mut()
            .filter_map(|s| s.stream.as_mut())
            .peekable();
        if yields && streams.peek().is_none() {
            tracing::info!("the console yields to a link");
            return ControlFlow::Break(Outcome::Ended(None));
        }
        for st in streams.filter(|_| yields) {
            let said = pf_l10n::client::link_session_running();
            st.session_notice = Some((said.into(), Instant::now()));
        }
        ControlFlow::Continue(())
    }

    /// Run the parent's commands on the first side, then write `state` if a value changed.
    /// `Break` is the parent's quit, which its closed pipe also sends.
    pub(super) fn control_tick(&mut self, sides: &mut [Side]) -> ControlFlow<Outcome> {
        let Some(from) = &self.opts.control else {
            return ControlFlow::Continue(());
        };
        self.control.held.extend(from.try_iter());
        if self.control.held.iter().any(|r| r.command == Command::Quit) {
            for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
                st.request_quit();
            }
            return ControlFlow::Break(Outcome::Ended(None));
        }
        let Some(st) = sides.first_mut().and_then(|s| s.stream.as_mut()) else {
            return ControlFlow::Continue(());
        };
        // A command waits for the connection. A new connection counts refusals from zero.
        let Some(c) = st.connector.clone() else {
            self.control.asked = None;
            return ControlFlow::Continue(());
        };
        for Received { command, line } in std::mem::take(&mut self.control.held) {
            if let Err((reason, detail)) = self.run_command(st, &c, command, &line) {
                emit(SessionLine::Rejected(&Rejected::new(&line, reason, detail)));
            }
        }
        let live = c.mode();
        if let Some((line, before, refusals)) = &self.control.asked {
            if c.mode_refusals() != *refusals {
                let rejected = Rejected::new(line, Reason::Refused, "the host refused the mode");
                emit(SessionLine::Rejected(&rejected));
                self.control.asked = None;
            } else if live != *before {
                self.control.asked = None;
            }
        }
        let state = State {
            mode: live.into(),
            mute: c.audio_mute() & punktfunk_core::client::AUDIO_MUTE_LOCAL != 0,
            stats: st.chosen.stats,
            mouse: match st.capture.as_ref().is_some_and(|cap| cap.desktop()) {
                true => MouseMode::Desktop,
                false => MouseMode::Capture,
            },
            fullscreen: self.fullscreen,
        };
        if self.control.told != Some(state) {
            emit(SessionLine::State(&state));
            self.control.told = Some(state);
        }
        ControlFlow::Continue(())
    }

    /// One command on the connected stream. `Err` is why it did not apply.
    fn run_command(
        &mut self,
        st: &mut StreamState,
        c: &NativeClient,
        command: Command,
        line: &str,
    ) -> Result<(), (Reason, &'static str)> {
        match command {
            // `control_tick` ends the session before it runs a command.
            Command::Quit => {}
            Command::Yield => return Err((Reason::Unavailable, "only the console yields")),
            Command::Mode(mode) => {
                let live = c.mode();
                if st.ask_mode(mode.into()).is_err() {
                    return Err((Reason::Unavailable, "the session is closing"));
                }
                // The live mode asked again gets no answer to wait for.
                if ModeSpec::from(live) != mode {
                    self.control.asked = Some((line.to_string(), live, c.mode_refusals()));
                }
            }
            Command::Mute(on) => c.set_audio_muted(on),
            Command::Stats(tier) => {
                st.chosen.stats = tier;
                render_osd(st, tier);
            }
            Command::Mouse(model) => {
                let desktop = model == MouseMode::Desktop;
                let runs = |st: &StreamState| st.capture.as_ref().map(|cap| cap.desktop());
                if runs(st) == Some(!desktop) {
                    self.toggle_mouse_mode(st);
                }
                if runs(st) != Some(desktop) {
                    let detail = "Game Mode on the host keeps the mouse captured";
                    return Err((Reason::Unavailable, detail));
                }
            }
            Command::Fullscreen(on) => {
                if self.fullscreen != on {
                    self.toggle_fullscreen(Some(st));
                }
            }
        }
        Ok(())
    }
}
