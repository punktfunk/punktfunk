//! The network speed test of one host. It connects and measures, then it has an answer or a reason.
//!
//! The page asks for a test as it opens, and again on Try again. The console's slot
//! ([`crate::model::ConsoleShared::set_speed`]) holds the test, and the page reads it every frame.
//! Leaving the page empties the slot, so a report that comes after that is dropped. The host itself
//! finishes its burst either way.
//!
//! The answer is a bitrate for the console's own default. A host whose preset sets a bitrate does not
//! stream at that default, so there the page says so and offers nothing to set.
//!
//! [`SpeedTest::step`] is the one place it acts, and [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow, SpeedPhase, SpeedStatus};
use crate::screens::card_menu::host_mark;
use crate::screens::{Ctx, Outbox, Screen, ScreenState};
use crate::view::curve::Eased;
use crate::view::shell::Title;
use crate::view::Hosted;
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::{client, common};

mod view;

pub(crate) struct SpeedTest {
    /// As the console lists it now, or as it last did.
    host: HostRow,
    test: SpeedStatus,
    curve: Eased,
    /// The console's clock at the last frame.
    t: f64,
    /// The button in focus.
    on: Option<Act>,
}

/// What a button does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Act {
    /// Writes the recommendation as the default bitrate.
    Apply,
    Again,
    Close,
}

pub(crate) enum Msg {
    On(Act),
    Press(Act),
    /// The page is about to be drawn.
    Frame,
}

impl SpeedTest {
    /// Asks for a test of `host`, and gives the page that shows it.
    pub(crate) fn open(host: &HostRow, fx: &mut Outbox) -> Screen {
        fx.cmds.push(ask(host));
        Screen::SpeedTest(Hosted::of(SpeedTest {
            host: host.clone(),
            test: SpeedStatus::new(host.key.clone(), host.name.clone()),
            curve: Eased::default(),
            t: 0.0,
            on: None,
        }))
    }

    /// The buttons, the first of which is what one came for.
    fn acts(&self) -> Vec<Act> {
        match &self.test.phase {
            SpeedPhase::Done { .. } if self.sets_its_own().is_none() => {
                vec![Act::Apply, Act::Close]
            }
            SpeedPhase::Failed(_) => vec![Act::Again, Act::Close],
            _ => vec![Act::Close],
        }
    }

    fn word(&self, act: Act) -> &'static str {
        match act {
            Act::Apply => client::speedtest_set_default(),
            Act::Again => common::common_retry(),
            Act::Close if self.runs() => common::common_cancel(),
            Act::Close => common::common_close(),
        }
    }

    /// The test has neither an answer nor a reason yet.
    fn runs(&self) -> bool {
        !matches!(
            self.test.phase,
            SpeedPhase::Done { .. } | SpeedPhase::Failed(_)
        )
    }

    /// The preset that sets the bitrate this host streams at, if one does.
    fn sets_its_own(&self) -> Option<&str> {
        let preset = self.host.bound_preset.as_ref();
        preset
            .filter(|p| p.bitrate_kbps.is_some())
            .map(|p| p.name.as_str())
    }

    /// The measured rate and the recommendation, once there is an answer, kbps.
    fn answer(&self) -> Option<(u32, u32)> {
        match self.test.phase {
            SpeedPhase::Done {
                throughput_kbps,
                recommended_kbps,
                ..
            } => Some((throughput_kbps, recommended_kbps)),
            _ => None,
        }
    }
}

fn ask(host: &HostRow) -> ConsoleCmd {
    ConsoleCmd::SpeedTest {
        key: host.key.clone(),
        addr: host.addr.clone(),
        port: host.port,
        fp_hex: host.fp_hex.clone(),
        host_name: host.name.clone(),
    }
}

/// Writes `kbps` as the default bitrate, up to what this platform streams at, and says so.
fn apply(kbps: u32, ctx: &mut Ctx) -> String {
    let ceiling = crate::screens::settings::rows::bitrate_ceiling_kbps(ctx.device.platform);
    ctx.write(|ctx| {
        ctx.settings.bitrate_kbps = kbps.min(ceiling);
        true
    });
    let rate = common::common_mbits(ctx.settings.bitrate_kbps / 1_000);
    client::speedtest_applied_default(rate)
}

impl ScreenState for SpeedTest {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(act) => {
                self.on = Some(act);
                return Some(MenuPulse::Move);
            }
            Msg::Frame => {
                let dt = ctx.t - std::mem::replace(&mut self.t, ctx.t);
                if let Some(now) = ctx.hosts.iter().find(|h| h.key == self.host.key) {
                    self.host.clone_from(now);
                }
                let now = ctx.console.speed().filter(|s| s.key == self.host.key);
                self.test = now.unwrap_or_else(|| self.test.clone());
                let (done, rec) = self.answer().unzip();
                self.curve.step(&self.test, done, rec, dt);
                return None;
            }
            Msg::Press(Act::Again) => {
                fx.cmds.push(ask(&self.host));
                return Some(MenuPulse::Confirm);
            }
            Msg::Press(Act::Apply) => {
                let (_, kbps) = self.answer()?;
                fx.toast = Some(apply(kbps, ctx));
            }
            Msg::Press(Act::Close) => {}
        }
        ctx.console.set_speed(None);
        fx.pop();
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        client::speedtest_title().into()
    }

    fn titled(&self, _: &Ctx) -> Title {
        Title {
            mark: Some(host_mark(&self.host)),
            name: self.title(),
            state: vec![self.host.name.clone()],
            online: None,
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        let acts = self.acts();
        let on = self.on.filter(|on| acts.contains(on)).unwrap_or(acts[0]);
        vec![
            Hint::new(HintKey::Confirm, self.word(on)),
            Hint::new(HintKey::Back, self.word(Act::Close)),
        ]
    }
}

#[cfg(test)]
mod tests;
