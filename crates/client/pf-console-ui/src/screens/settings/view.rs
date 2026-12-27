//! What Settings looks like: the strip of sections over the rows of the one on show, and under them
//! what explains the row with focus. The rows run on under both, on the shell's trays.

use super::rows::{detail, row_icon, RowId, TABS};
use super::{Field, Msg, SettingsScreen, STRIP};
use crate::screens::Ctx;
use crate::view::kit::{Foot, Keyboard, List, Tabs, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuDir;
use pf_l10n::{client, common, console};

#[derive(Clone, PartialEq)]
pub(crate) struct Shows {
    tab: usize,
    /// Focus is on the strip.
    strip: bool,
    rows: Vec<RowSpec>,
    /// The row with focus, or the one that gets it back from the strip.
    at: usize,
    /// Its explainer and its icon.
    words: String,
    mark: Option<&'static str>,
    typing: Option<Typing>,
    /// What the open field is called and holds.
    told: Option<(String, String)>,
    /// Which half second of the console's clock it is. A screen reads the catalog no more often
    /// than that ([`crate::store::SettingsStore::presets`]).
    half: u64,
}

fn settings(shows: Shows) -> Element {
    let Shows {
        tab,
        strip,
        rows,
        at,
        words,
        mark,
        typing,
        told,
        half: _,
    } = shows;
    let names = TABS.iter().map(|(section, _)| section.name().to_owned());
    // The keyboard brings a tray of its own.
    let under = !typing.is_some_and(|t| t.drawn());
    rsx! {
        column {
            grow: true,
            onjump: |e: Event<isize>| send(Msg::Turn(*e.data())),
            onback: |_| send(Msg::Back),
            onsecondary: |_| send(Msg::Type),
            column {
                fill: true,
                over: true,
                onmove: |e: Event<MenuDir>| {
                    if *e.data() == MenuDir::Down {
                        send(Msg::Rows);
                    }
                },
                Tabs {
                    id: STRIP,
                    labels: names.collect::<Vec<_>>(),
                    at: tab,
                    ontab: |to| send(Msg::Show(to)),
                    onpick: |_| send(Msg::Rows),
                    onfocus: |_| send(Msg::Strip),
                }
            }
            for tab in [tab] {
                List {
                    key: "{tab}",
                    rows: rows.clone(),
                    at,
                    waits: strip,
                    under: true,
                    typing,
                    told: told.clone(),
                    onpick: |i| send(Msg::Choose(i)),
                    onadjust: |(i, by)| send(Msg::Change(i, by)),
                    onseek: |(i, to)| send(Msg::Seek(i, to)),
                    onfocus: |i| send(Msg::On(i)),
                    ontyped: |typed| send(Msg::Typed(typed)),
                }
            }
        }
        Foot { words, mark, under }
        Keyboard { rows, typing, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

impl SettingsScreen {
    /// The row that `field` types into, and what it shows for `text`: the digits so far with their
    /// unit, or what is to be typed.
    fn typed(&self, field: Field, text: &str, ctx: &Ctx) -> (RowId, String) {
        // The size types into Custom size when that row opened the field.
        let size = match self.row(ctx) {
            Some(RowId::CustomSize) => RowId::CustomSize,
            _ => RowId::Resolution,
        };
        match (field, text) {
            (Field::Bitrate, "") => (RowId::Bitrate, common::common_unit_mbits().into()),
            (Field::Bitrate, _) => (RowId::Bitrate, common::common_mbits(text)),
            (Field::Scale, "") => (RowId::RenderScale, "%".into()),
            (Field::Scale, _) => (RowId::RenderScale, common::common_percent(text)),
            (Field::Width, "") => (size, client::player_resolution_width().into()),
            (Field::Width, _) => (size, format!("{text} × \u{2026}")),
            (Field::Height(w), "") => (size, console::console_resolution_typing_height(w)),
            (Field::Height(w), _) => (size, format!("{w} × {text}")),
        }
    }
}

impl Drawn for SettingsScreen {
    type Props = Shows;
    const COMPONENT: fn(Shows) -> Element = settings;

    fn props(&self, ctx: &Ctx) -> Shows {
        let ids = self.row_ids(ctx);
        let mut rows: Vec<RowSpec> = ids.iter().map(|id| self.spec(*id, &ids, ctx)).collect();
        let at = self.at(&ids);
        let on = ids.get(at).copied();
        let told = self.typing.as_ref().map(|(field, text)| {
            let (row, value) = self.typed(*field, text, ctx);
            if let Some(i) = ids.iter().position(|id| *id == row) {
                rows[i].value = Some(value);
                rows[i].value_dim = text.is_empty();
                rows[i].caret = true;
            }
            let name = match field {
                Field::Bitrate => client::player_bitrate_kbps_entry(),
                Field::Scale => client::player_render_scale_entry(),
                Field::Width => console::console_resolution_width_entry(),
                Field::Height(_) => console::console_resolution_height_entry(),
            };
            (name.to_owned(), text.clone())
        });
        Shows {
            tab: self.tab,
            strip: self.strip,
            rows,
            at,
            words: on.map_or_else(String::new, |id| detail(id, ctx).into_owned()),
            mark: on.map(row_icon),
            typing: told.is_some().then(|| Typing::digits(ctx.device)),
            told,
            half: (ctx.t * 2.0) as u64,
        }
    }

    fn on_change(&self, was: &Shows, now: &Shows) -> Option<Msg> {
        if now.strip && !was.strip {
            return Some(Msg::Enter);
        }
        (was.half != now.half).then_some(Msg::Look)
    }
}
