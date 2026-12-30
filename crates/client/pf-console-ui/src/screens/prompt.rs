//! A question the app asks through the console, where a system alert would be out of a
//! pad's reach: "Open this link?" for a link that names a saved host by a guessable
//! reference. One row per answer; Back answers none of them.
//!
//! The answer leaves as [`ConsoleCmd::PromptAnswer`] carrying the prompt's `id`, so the app
//! can drop a reply to a question it no longer holds. The shell's own questions answer nobody:
//! [`Question::exit`]'s yes quits, [`Question::reset_settings`]'s resets,
//! [`Question::hdr_without_headroom`]'s turns HDR on, [`Question::second_stream`]'s
//! joins a side, [`Question::wifi_lock`]'s keeps the Wi-Fi on one access point,
//! [`Question::take_over`]'s dials the connect it holds.
//!
//! [`Question`] is the screen's state, and [`Question::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::preset::Scope;
use crate::screens::settings::rows;
use crate::screens::{ConnectIntent, Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::sides::SideId;

mod view;

/// What the app asks. `choices` are row labels, the default first.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub message: String,
    pub choices: Vec<String>,
}

/// The shell's own questions, answered here: the app hears nothing.
enum Own {
    /// Row 0 quits.
    Exit,
    /// Row 1 resets every setting; row 0, Cancel, is where focus begins.
    ResetSettings,
    /// Row 0 turns HDR on, in the device's settings or a preset's.
    HdrWithoutHeadroom(Scope),
    /// Each row but the last joins the side at its index.
    JoinSide(Vec<SideId>),
    /// Row 0 turns the Wi-Fi lock on; any answer ends the asking.
    WifiLock,
    /// Row 1 dials this connect, taking its profile over; row 0, Cancel, is where focus begins.
    TakeOver(Box<ConnectIntent>),
}

pub(crate) struct Question {
    prompt: Prompt,
    own: Option<Own>,
    /// The row that has focus.
    on: usize,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(usize),
    /// OK on a row, or Back, which answers none of them.
    Answer(Option<usize>),
}

impl Question {
    pub(crate) fn new(prompt: Prompt) -> Question {
        Question {
            prompt,
            own: None,
            on: 0,
        }
    }

    fn own(own: Own, title: &str, message: &str, choices: &[&str]) -> Question {
        Question {
            own: Some(own),
            ..Question::new(Prompt {
                id: String::new(),
                title: title.into(),
                message: message.into(),
                choices: choices.iter().map(|&c| c.into()).collect(),
            })
        }
    }

    pub(crate) fn exit() -> Question {
        use pf_l10n::{common, console};
        Self::own(
            Own::Exit,
            console::console_exit_title(),
            console::console_exit_message(),
            &[console::console_exit_confirm(), common::common_cancel()],
        )
    }

    pub(crate) fn reset_settings() -> Question {
        use pf_l10n::{client, common};
        Self::own(
            Own::ResetSettings,
            client::prefs_reset_all_title(),
            client::prefs_reset_all_body(),
            &[common::common_cancel(), common::common_reset()],
        )
    }

    /// Why HDR may look darker on this display, asked once before the row turns on.
    pub(crate) fn hdr_without_headroom(scope: Scope) -> Question {
        use pf_l10n::{client, common};
        Self::own(
            Own::HdrWithoutHeadroom(scope),
            client::player_hdr_enabled_no_headroom_title(),
            client::player_hdr_enabled_no_headroom_body(),
            &[
                client::player_hdr_enabled_no_headroom_confirm(),
                common::common_cancel(),
            ],
        )
    }

    /// After a stream that a Wi-Fi scan stalled: whether streams keep this device on one
    /// access point from now on. Asked once (`Settings::wifi_lock_asks`).
    pub(crate) fn wifi_lock() -> Question {
        use pf_l10n::client;
        Self::own(
            Own::WifiLock,
            client::player_wifi_lock_offer_title(),
            client::player_wifi_lock_offer_body(),
            &[
                client::player_wifi_lock_offer_confirm(),
                client::player_wifi_lock_offer_decline(),
            ],
        )
    }

    /// A side's stream failed to start while other sides play: a row for each of `playing`,
    /// by its name, joins it, and Cancel stays.
    pub(crate) fn second_stream(playing: &[(SideId, &str)]) -> Question {
        use pf_l10n::{common, console};
        let mut choices: Vec<&str> = playing.iter().map(|&(_, name)| name).collect();
        choices.push(common::common_cancel());
        Self::own(
            Own::JoinSide(playing.iter().map(|&(side, _)| side).collect()),
            console::console_side_second_stream_title(),
            console::console_side_second_stream_body(),
            &choices,
        )
    }

    /// "Play on this device instead?", before `intent` dials a profile somebody else uses.
    pub(crate) fn take_over(intent: ConnectIntent, body: &str) -> Question {
        use pf_l10n::{client, common};
        Self::own(
            Own::TakeOver(Box::new(intent)),
            client::profile_take_over_title(),
            body,
            &[common::common_cancel(), client::profile_take_over_confirm()],
        )
    }

    fn answer(&self, choice: Option<usize>, ctx: &mut Ctx, fx: &mut Outbox) {
        match &self.own {
            Some(Own::Exit) => fx.quit = choice == Some(0),
            Some(Own::ResetSettings) if choice == Some(1) => {
                ctx.write(|c| {
                    c.settings.reset_to_defaults();
                    true
                });
            }
            Some(Own::HdrWithoutHeadroom(scope)) if choice == Some(0) => {
                rows::allow_hdr_without_headroom(scope, ctx, fx);
            }
            Some(Own::ResetSettings | Own::HdrWithoutHeadroom(_)) => {}
            Some(Own::JoinSide(sides)) => fx.join = choice.and_then(|i| sides.get(i).copied()),
            Some(Own::WifiLock) => {
                ctx.write(|c| {
                    c.settings.answer_wifi_lock(choice == Some(0));
                    true
                });
            }
            Some(Own::TakeOver(intent)) => {
                fx.connect = (choice == Some(1)).then(|| ConnectIntent {
                    take_over: true,
                    ..(**intent).clone()
                });
            }
            None => fx.cmds.push(ConsoleCmd::PromptAnswer {
                id: self.prompt.id.clone(),
                choice,
            }),
        }
        fx.pop();
    }
}

impl ScreenState for Question {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(i) => {
                self.on = i;
                Some(MenuPulse::Move)
            }
            Msg::Answer(choice) => {
                self.answer(choice, ctx, fx);
                choice.map(|_| MenuPulse::Confirm)
            }
        }
    }

    /// The sheet says it.
    fn title(&self) -> String {
        String::new()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        let choice = self.prompt.choices.get(self.on);
        let choice = choice.map(|c| Hint::new(HintKey::Confirm, c.clone()));
        let cancel = Hint::new(HintKey::Back, pf_l10n::common::common_cancel());
        choice.into_iter().chain([cancel]).collect()
    }

    /// The question, and the answer that has focus.
    fn announcement(&self, _ctx: &Ctx) -> Option<String> {
        let choice = self.prompt.choices.get(self.on)?;
        Some(format!("{} {choice}", self.prompt.message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use pf_client_core::trust::Settings;

    fn bed(question: Question) -> Testbed<Hosted<Question>> {
        Testbed::new(Hosted::of(question), &[])
    }

    /// The app's question, answered with `events`.
    fn answer(events: &[MenuEvent]) -> Outbox {
        let mut bed = bed(Question::new(Prompt {
            id: "link".into(),
            title: "Open this link?".into(),
            message: "Connect to Desk?".into(),
            choices: vec!["Connect".into(), "Cancel".into()],
        }));
        for ev in events {
            bed.pad(*ev);
        }
        bed.fx
    }

    /// What a question says breaks into lines on its sheet, which is no wider for it and keeps its
    /// distance from both sides of the screen.
    #[test]
    fn a_long_message_breaks_on_its_sheet() {
        for wide in [1280.0, 390.0] {
            let card = |message: String| {
                let mut bed = bed(Question::new(crate::Prompt {
                    id: "q".into(),
                    title: "Reset".into(),
                    message,
                    choices: vec!["Keep".into(), "Reset".into()],
                }));
                bed.rect.right = wide;
                bed.settle();
                let rect = bed.screen.tree().modal_rect();
                rect.expect("a sheet")
            };
            let (short, long) = (card("All.".into()), card("Paired hosts stay. ".repeat(12)));
            assert!(
                (short.width() - long.width()).abs() < 1.0,
                "{short:?} {long:?}"
            );
            assert!(long.left > 8.0 && long.right < wide - 8.0, "{long:?}");
        }
    }

    /// The pad's first OK lands on Cancel, which dials nothing; Down then OK dials with the flag.
    #[test]
    fn a_take_over_needs_cancel_passed() {
        let row = crate::model::HostRow::fixture("aa11", "Desk");
        let down = MenuEvent::Move(MenuDir::Down);
        for (events, yes) in [
            (&[MenuEvent::Confirm][..], false),
            (&[MenuEvent::Back][..], false),
            (&[down, MenuEvent::Confirm][..], true),
        ] {
            let intent = ConnectIntent::to_host(&row, None);
            let mut bed = bed(Question::take_over(intent, "iPad is playing as Kid."));
            for ev in events {
                bed.pad(*ev);
            }
            let dials = bed.fx.connect.map(|i| i.take_over);
            assert_eq!(dials, yes.then_some(true), "{events:?}");
            assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
        }
    }

    #[test]
    fn ok_answers_the_focused_choice_and_closes() {
        let fx = answer(&[MenuEvent::Move(MenuDir::Down), MenuEvent::Confirm]);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PromptAnswer {
                id: "link".into(),
                choice: Some(1),
            }]
        );
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    /// The pad's first OK lands on Cancel; Down then OK resets every setting through the store,
    /// and the app hears no answer.
    #[test]
    fn reset_needs_cancel_passed_and_writes_the_store() {
        let changed = Settings {
            codec: "av1".into(),
            show_advanced: true,
            ..Settings::default()
        };
        for (events, reset) in [
            (&[MenuEvent::Confirm][..], false),
            (&[MenuEvent::Back][..], false),
            (
                &[MenuEvent::Move(MenuDir::Down), MenuEvent::Confirm][..],
                true,
            ),
        ] {
            let mut bed = bed(Question::reset_settings());
            bed.store.set(changed.clone());
            bed.settings = changed.clone();
            for ev in events {
                bed.pad(*ev);
            }
            assert!(bed.fx.cmds.is_empty(), "{events:?}");
            assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
            let want = if reset {
                Settings::default()
            } else {
                changed.clone()
            };
            assert_eq!(bed.store.snapshot().0, want, "{events:?}");
            assert_eq!(bed.settings, want, "{events:?}: the open screen shows it");
        }
    }

    #[test]
    fn back_answers_none_and_closes() {
        let fx = answer(&[MenuEvent::Back]);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PromptAnswer {
                id: "link".into(),
                choice: None,
            }]
        );
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn it_moves_by_the_rules() {
        let steps: [fn(&mut Testbed<_>); 2] = [
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Down),
        ];
        Testbed::walk(|| bed(Question::exit()), 200, &steps);
    }
}
