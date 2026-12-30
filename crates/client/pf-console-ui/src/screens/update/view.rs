//! What the update screen looks like: where the update stands in one sentence, then what installing
//! does and the notes to read.

use super::{Msg, UpdateScreen};
use crate::model::{AppUpdate, UpdateEnd, UpdateHow, UpdatePhase};
use crate::screens::Ctx;
use crate::theme::{size, space, Tone, Type};
use crate::view::kit::{Passage, Statement, StatementPage};
use crate::view::{prelude::*, Drawn};
use pf_l10n::{client as m, console};

/// A style and an ink.
type Look = (Type, Tone);
/// Where the install stands.
const STATUS: Look = (Type::STRONG, Tone::FULL);
const HEADING: Look = STATUS;
const BODY: Look = (Type::BODY, Tone::TEXT);
/// What installing does.
const FACT: Look = (Type::BODY, Tone::SECOND);
/// A command or an address to type elsewhere.
const CODE: Look = (Type::VALUE, Tone::FULL);
/// Why an install failed.
const FINE: Look = (Type::FINE, Tone::THIRD);

/// Where an install stands, what installing does, then the notes.
pub(super) fn lines(u: &AppUpdate) -> Vec<Passage> {
    let mut out = Vec::new();
    let Some(offer) = &u.offer else {
        return out;
    };
    let v = &offer.version;
    let mut push = |(style, tone): Look, words: String| out.push(Passage { words, style, tone });
    match &u.phase {
        UpdatePhase::Installing(Some(p)) => push(STATUS, m::appupdate_downloading(p)),
        UpdatePhase::Installing(None) => push(STATUS, m::appupdate_installing().into()),
        UpdatePhase::Ended(UpdateEnd::Installed) => push(STATUS, m::appupdate_installed(v)),
        UpdatePhase::Ended(UpdateEnd::RestartComputer) => {
            push(STATUS, m::appupdate_restart_computer().into())
        }
        UpdatePhase::Ended(UpdateEnd::NotYetAvailable) => push(STATUS, m::appupdate_not_yet(v)),
        UpdatePhase::Ended(UpdateEnd::Command(cmd)) => {
            push(STATUS, m::appupdate_run_command().into());
            push(CODE, cmd.clone());
        }
        UpdatePhase::Ended(UpdateEnd::Failed(why)) => {
            push(STATUS, m::appupdate_failed().into());
            push(FINE, why.clone());
        }
        _ => push(STATUS, m::appupdate_available(v)),
    }
    match &offer.how {
        UpdateHow::Install => {
            push(FACT, m::appupdate_restarts_app().into());
            if offer.restarts_host {
                push(FACT, m::appupdate_restarts_host().into());
            }
        }
        UpdateHow::Command(cmd) => {
            push(BODY, m::appupdate_run_command().into());
            push(CODE, cmd.clone());
        }
        UpdateHow::Download(url) => {
            push(BODY, console::console_update_download_page().into());
            push(CODE, url.clone());
        }
        UpdateHow::Elsewhere => {}
    }
    if !offer.notes.is_empty() {
        push(BODY, String::new());
        push(HEADING, m::appupdate_notes().into());
        for line in &offer.notes {
            push(BODY, line.clone());
        }
    }
    out
}

/// Nothing in it takes focus, so every verb is the whole screen's, and a step reads on.
fn update(u: AppUpdate) -> Element {
    let mut lines = lines(&u).into_iter();
    let mut words = || lines.next().map(|p| p.words);
    let (sentence, line) = (words().unwrap_or_default(), words());
    let line = line.filter(|line| !line.is_empty());
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onactivate: |_| send(Msg::Install),
            onsecondary: |_| send(Msg::Copy),
            onback: |_| send(Msg::Leave),
            StatementPage {
                Statement { sentence, line, style: Type::HERO }
                column { fill: true, max_width: size::STATEMENT_W, gap: space::LINE_GAP,
                    for (i, Passage { words, style, tone }) in lines.enumerate() {
                        text { key: "{i}", style, tone, "{words}" }
                    }
                }
            }
        }
    }
}

impl Drawn for UpdateScreen {
    type Props = AppUpdate;
    const COMPONENT: fn(AppUpdate) -> Element = update;

    fn props(&self, ctx: &Ctx) -> AppUpdate {
        super::view(ctx.device).clone()
    }

    fn on_change(&self, _: &AppUpdate, _: &AppUpdate) -> Option<Msg> {
        Some(Msg::Answered)
    }
}
