//! What Settings looks like: the sections, the rows of the one on show, and beside them what the row
//! with focus does. A preset's page looks the same ([`page`]).

use super::rows::{detail, RowId, TABS};
use super::{Field, Msg, SettingsScreen, STRIP};
use crate::screens::home::layout::{Layout, HOME_LAYOUTS};
use crate::screens::Ctx;
use crate::view::kit::{ExplainerProps, Keyboard, Looks, RowCards, Scene, SectionsPage, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuDir;
use pf_l10n::{client, common, console};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Shows {
    pub(crate) sections: Vec<String>,
    /// The one on show.
    pub(crate) tab: usize,
    /// Focus is on it.
    pub(crate) strip: bool,
    pub(crate) rows: Vec<RowSpec>,
    /// The row with focus, or the one that gets it back from the sections.
    pub(crate) at: usize,
    /// What that row does. Home's layouts are shown too, by which of them holds.
    pub(crate) words: String,
    pub(crate) layout: Option<Layout>,
    pub(crate) typing: Option<Typing>,
    /// What the open field is called and holds.
    pub(crate) told: Option<(String, String)>,
    /// Which half second of the console's clock it is. A screen reads the catalog no more often
    /// than that ([`crate::store::SettingsStore::presets`]).
    pub(crate) half: u64,
}

/// The sections with the rows of one of them, for a screen that takes [`Msg`].
pub(crate) fn page(shows: Shows) -> Element {
    let Shows {
        sections,
        tab,
        strip,
        rows,
        at,
        words,
        layout,
        typing,
        told,
        half: _,
    } = shows;
    // Rows that take the place of another section's arrive as those did.
    let first = use_hook(|| Rc::new(Cell::new(Some(tab))));
    first.set(first.get().filter(|first| *first == tab));
    let anew = first.get().is_none();
    let looks = layout.map(|layout| {
        rsx! {
            Looks {
                looks: vec![
                    (Scene::Rows, HOME_LAYOUTS[0].1()),
                    (Scene::Picture, HOME_LAYOUTS[1].1()),
                ],
                at: usize::from(layout == Layout::Picture),
            }
        }
    });
    let explains = rows.get(at).map(|row| {
        ExplainerProps::builder()
            .title(row.label.clone())
            .words(words)
            .children(looks.unwrap_or_else(|| rsx! {}))
            .build()
    });
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onback: |_| send(Msg::Back),
            onsecondary: |_| send(Msg::Type),
            // A step aside goes back to the row that was left, not to the nearest one.
            onmove: move |e: Event<MenuDir>| {
                if strip && matches!(*e.data(), MenuDir::Right | MenuDir::Down) {
                    send(Msg::Rows);
                }
            },
            SectionsPage {
                id: STRIP,
                labels: sections,
                at: tab,
                ontab: |to| send(Msg::Show(to)),
                onpick: |()| send(Msg::Rows),
                onfocus: |()| send(Msg::Strip),
                explains,
                keys: rsx! {
                    Keyboard { rows: rows.clone(), typing, ontyped: |typed| send(Msg::Typed(typed)) }
                },
                for tab in [tab] {
                    RowCards {
                        key: "{tab}",
                        rows: rows.clone(),
                        at,
                        waits: strip,
                        anew,
                        typing,
                        told: told.clone(),
                        onpick: |i| send(Msg::Choose(i)),
                        onadjust: |(i, by)| send(Msg::Change(i, by)),
                        onseek: |(i, to)| send(Msg::Seek(i, to)),
                        ontertiary: |i| send(Msg::Clear(i)),
                        onfocus: |i| send(Msg::On(i)),
                        ontyped: |typed| send(Msg::Typed(typed)),
                    }
                }
            }
        }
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
    const COMPONENT: fn(Shows) -> Element = page;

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
            sections: (TABS.iter().map(|(section, _)| section.name().into())).collect(),
            tab: self.tab,
            strip: self.strip,
            rows,
            at,
            words: on.map_or_else(String::new, |id| detail(id, ctx).into_owned()),
            layout: (on == Some(RowId::HomeLayout)).then(|| Layout::of(ctx.settings)),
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
