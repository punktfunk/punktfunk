//! What a host's page says beside its rows: its title line, its facts, and what the row in focus
//! does. Words alone, from what [`CardMenu`] knows; [`super::view`] sets them.

use super::{Action, CardMenu, Section};
use crate::art::pictures::Wide;
use crate::model::HostRow;
use crate::screens::Ctx;
use crate::view::kit::Mark;
use crate::view::shell::Title;
use pf_client_core::host_status::Status;
use pf_l10n::{client, common, console};

/// The one place where a host's page reads whether its host answers. `None` says nothing about it:
/// a host with an invite has no such state, and nobody knows it of one that was not asked yet.
pub(super) fn answers(host: &HostRow) -> Option<bool> {
    (host.invite_ended.is_none() && !host.unasked).then_some(host.online)
}

/// The mark of `host` in a title line: dimmed while it does not answer, an outline while it has yet to
/// be asked. A host with an invite is never asked, so its mark waits for nothing.
pub(crate) fn host_mark(host: &HostRow) -> Mark {
    Mark::Host {
        name: host.name.clone(),
        os: host.os.clone(),
        on: answers(host).or(host.invite_ended.map(|_| true)),
    }
}

/// A host's system as its maker writes it, from the most exact name down that is known here.
fn system(os: &str) -> Option<&'static str> {
    let name = |token: &str| match token {
        "windows" => Some("Windows"),
        "macos" => Some("macOS"),
        "steamos" => Some("SteamOS"),
        "bazzite" => Some("Bazzite"),
        "linux" => Some("Linux"),
        _ => None,
    };
    os.split('/').rev().find_map(name)
}

/// What the Overview of a host's page shows over its facts.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Runs {
    /// The title that the host has up.
    pub(crate) name: String,
    /// It has a wide picture.
    pub(crate) pictured: bool,
    /// That picture, once it is here.
    pub(crate) wide: Option<Wide>,
}

/// What each thing is called, and what it is.
pub(crate) type Named = Vec<(String, String)>;

/// What a row does: what it is called, in words, and the facts it goes by.
#[derive(Clone, PartialEq)]
pub(crate) struct Explains {
    pub(crate) title: String,
    pub(crate) words: String,
    pub(crate) facts: Named,
}

impl CardMenu {
    /// The title line: the host's system, its name, and its state with its system and its address.
    pub(super) fn head(&self) -> Title {
        let h = &self.host;
        let on = answers(h);
        let status = match (on, h.invite_ended) {
            (Some(on), _) => Some(Status::from_parts(
                on,
                h.paired,
                h.wakes_on_ok(),
                "",
                h.local,
            )),
            (None, Some(ended)) => Some(Status::of_invite(ended)),
            (None, None) => None,
        };
        let state = [
            status.map(|s| s.sentence()),
            system(&h.os).map(String::from),
            Some(h.addr.clone()).filter(|a| !a.is_empty()),
        ];
        Title {
            mark: Some(host_mark(h)),
            name: h.name.clone(),
            state: state.into_iter().flatten().collect(),
            online: on,
        }
    }

    /// The facts of the Overview in their groups. A group with nothing to say is left out.
    pub(super) fn facts(&self, rows: &[Action], ctx: &Ctx) -> Vec<(String, Named)> {
        let (h, book) = (&self.host, ctx.profiles);
        let has = |a| rows.contains(&a);
        let fact = |name: &str, value: String| Some((name.to_owned(), value));
        let mut stream = Vec::new();
        if has(Action::BindPreset) {
            let preset = h.bound_preset.as_ref().map(|p| p.name.clone());
            let preset = preset.unwrap_or_else(|| client::hostcard_default_settings().into());
            stream.extend(fact(console::console_host_default_preset(), preset));
            let screen = h.screens.as_ref().filter(|_| has(Action::Screen(0)));
            let screen = screen.map(|s| s.rows_under(h.screen_preset()));
            let screen = screen.and_then(|rows| rows.into_iter().find(|r| r.checked));
            let screen = screen.map(|picked| picked.label);
            stream.extend(screen.and_then(|s| fact(client::hostcard_section_screen(), s)));
        }
        if book.choice(h) {
            let who = h.remembered().map(|p| p.display_name.clone());
            let who = who.unwrap_or_else(|| client::profile_ask_every_time().into());
            stream.extend(fact(console::console_host_profile(), who));
        }
        let mut link = Vec::new();
        if !h.addr.is_empty() {
            link.extend(fact(client::hosts_field_address(), h.addr.clone()));
        }
        if has(Action::Clipboard) {
            let shared = on_off(h.clipboard_sync).into();
            link.extend(fact(console::console_host_clipboard(), shared));
        }
        if let Some(ago) = h.last_used.map(|at| ago(at, ctx.now_ms)) {
            link.extend(fact(client::player_host_sort_last_connected(), ago));
        }
        let paired = match h.paired {
            true => client::hostcard_paired(),
            false => client::hostcard_status_not_paired(),
        };
        let this = fact(client::hostcard_section_pairing(), paired.into());
        [
            (Section::Stream, stream),
            (Section::Connection, link),
            (Section::Device, this.into_iter().collect()),
        ]
        .into_iter()
        .filter(|(_, facts)| !facts.is_empty())
        .map(|(s, facts)| (s.name().to_owned(), facts))
        .collect()
    }

    /// What row `a` does. A row that is off says why instead.
    pub(super) fn explains(&self, a: Action, ctx: &Ctx) -> Explains {
        let h = &self.host;
        let mut facts = Vec::new();
        let words = match a {
            Action::BindPreset => client::preset_bind_host_hint().into(),
            Action::Pin(_) => client::preset_pin_hint().into(),
            Action::SwitchProfile => console::console_host_profile_hint().into(),
            Action::Screen(_) => {
                (self.row(a, ctx).note).unwrap_or_else(|| client::screen_hint().into())
            }
            Action::SpeedTest => console::console_host_speed_hint().into(),
            Action::Controller => console::console_host_controller_hint().into(),
            Action::Clipboard => client::hosts_clipboard_hint().into(),
            Action::KeepAddress => {
                facts.push((client::hosts_field_address().into(), h.addr.clone()));
                client::hosts_keep_address_hint().into()
            }
            Action::Edit => console::console_host_edit_hint().into(),
            Action::LauncherFiles => console::console_host_launcher_files_hint().into(),
            Action::Wake => console::console_host_wake_hint().into(),
            Action::Host(i) => match h.actions.get(i) {
                Some(act) if !act.available => super::refusal(act),
                Some(act) if act.danger => client::hostcard_action_confirm_body(&h.name),
                Some(act) if act.id == "power.sleep" => console::console_host_sleep_hint().into(),
                _ => String::new(),
            },
            Action::Pair => console::console_host_pair_again_hint().into(),
            Action::Unpair => client::hostcard_forget_identity_body().into(),
            Action::SendLogs => client::hostcard_send_logs_hint().into(),
            Action::Forget => client::hostcard_remove_body().into(),
            _ => String::new(),
        };
        Explains {
            title: self.name(a, ctx).trim_end_matches('\u{2026}').into(),
            words,
            facts,
        }
    }

    /// What OK does on row `a`, for the legend.
    pub(super) fn ok_word(a: Action) -> &'static str {
        match a {
            Action::Resume => client::lib_resume(),
            Action::Connect => client::lib_desktop_action(),
            Action::Clipboard | Action::KeepAddress | Action::Pin(_) => common::common_change(),
            Action::Screen(_) => common::common_select(),
            Action::SendLogs => common::common_send(),
            _ if Self::opens(a) => common::common_open(),
            _ => common::common_choose(),
        }
    }
}

pub(super) fn on_off(on: bool) -> &'static str {
    match on {
        true => common::common_on(),
        false => common::common_off(),
    }
}

/// How long before `now_ms` the UNIX second `at` was.
fn ago(at: u64, now_ms: u64) -> String {
    pf_client_core::library_layout::ago(now_ms.saturating_sub(at * 1000))
}
