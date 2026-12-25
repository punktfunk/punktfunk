//! What a preset's screens look like.

use super::super::settings::rows::{overrides_row, row_spec, RowId, Section};
use super::{EditMsg, Item, MenuMsg, NameMsg, Starter, ITEMS, NAME, SAVE};
use super::{PresetEdit, PresetMenu, PresetName, PresetStarter};
use crate::glyphs::{button_name, HintKey};
use crate::screens::Ctx;
use crate::view::kit::{Blurb, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::{client, common, console};

// --- the menu --------------------------------------------------------------------------------

/// What the menu goes by.
#[derive(Clone, PartialEq)]
pub(crate) struct MenuShows {
    armed: bool,
    /// Which half second of the console's clock it is. A screen reads the catalog no more often
    /// than that ([`crate::store::SettingsStore::presets`]).
    half: u64,
}

fn menu(MenuShows { armed, .. }: MenuShows) -> Element {
    let row = |item: Item| RowSpec {
        danger: item == Item::Delete,
        ..RowSpec::action(
            match item {
                Item::Edit => console::console_preset_menu_edit_settings(),
                Item::Rename => client::preset_menu_rename(),
                Item::Pin => console::console_preset_menu_pin(),
                Item::Delete if armed => console::console_preset_delete_confirm(),
                Item::Delete => console::console_preset_delete(),
            },
            true,
        )
    };
    rsx! {
        List {
            rows: ITEMS.map(row).to_vec(),
            onpick: |i| send(MenuMsg::Choose(i)),
            onfocus: |i| send(MenuMsg::On(i)),
        }
    }
}

impl Drawn for PresetMenu {
    type Props = MenuShows;
    const COMPONENT: fn(MenuShows) -> Element = menu;

    fn props(&self, ctx: &Ctx) -> MenuShows {
        MenuShows {
            armed: self.armed,
            half: (ctx.t * 2.0) as u64,
        }
    }

    fn on_change(&self, was: &MenuShows, now: &MenuShows) -> Option<MenuMsg> {
        (was.half != now.half).then_some(MenuMsg::Look)
    }
}

// --- the starter -----------------------------------------------------------------------------

const STARTERS: [Starter; 2] = [Starter::Empty, Starter::SecondScreen];

fn starters(_: ()) -> Element {
    let row = |starter| match starter {
        Starter::Empty => RowSpec::action(client::preset_starter_empty(), true),
        Starter::SecondScreen => RowSpec::action(client::screen_role_second(), true)
            .with_note(client::screen_role_second_hint()),
    };
    rsx! {
        List {
            rows: STARTERS.map(row).to_vec(),
            onpick: |i: usize| send(STARTERS[i]),
        }
    }
}

impl Drawn for PresetStarter {
    type Props = ();
    const COMPONENT: fn(()) -> Element = starters;

    fn props(&self, _: &Ctx) {}
}

// --- the name --------------------------------------------------------------------------------

/// The name, the row that saves it, and what is to say about it.
#[derive(Clone, PartialEq)]
pub(crate) struct NameShows {
    words: String,
    rows: Vec<RowSpec>,
    typing: Option<Typing>,
}

fn name(shows: NameShows) -> Element {
    let NameShows {
        words,
        rows,
        typing,
    } = shows;
    rsx! {
        Blurb { words, yields: true }
        List {
            rows: rows.clone(),
            typing,
            onpick: |i| send(if i == 0 { NameMsg::Open } else { NameMsg::Save }),
            ontyped: |typed| send(NameMsg::Typed(typed)),
        }
        Keyboard { rows, typing, ontyped: |typed| send(NameMsg::Typed(typed)) }
    }
}

impl Drawn for PresetName {
    type Props = NameShows;
    const COMPONENT: fn(NameShows) -> Element = name;

    fn props(&self, _: &Ctx) -> NameShows {
        let (label, hint) = (client::preset_name(), client::preset_name_placeholder());
        let field = RowSpec {
            id: Some(NAME.into()),
            caret: self.open.is_some(),
            ..RowSpec::field(label, self.name.clone(), hint)
        };
        let action = match self.id {
            Some(_) => common::common_save(),
            None => common::common_create(),
        };
        let save = RowSpec {
            id: Some(SAVE.into()),
            ..RowSpec::action(action, !self.name.trim().is_empty())
        };
        let words = self.error.as_deref();
        NameShows {
            words: words.unwrap_or(console::console_preset_name_hint()).into(),
            rows: vec![field, save],
            typing: self.open,
        }
    }
}

// --- the settings ----------------------------------------------------------------------------

/// A preset's settings, and over them which button gives one back to the global value.
#[derive(Clone, PartialEq)]
pub(crate) struct EditShows {
    hint: String,
    rows: Vec<RowSpec>,
}

fn edit(EditShows { hint, rows }: EditShows) -> Element {
    rsx! {
        Blurb { words: hint }
        List {
            rows,
            onpick: |i| send(EditMsg::Choose(i)),
            onadjust: |(i, by)| send(EditMsg::Change(i, by)),
            ontertiary: |i| send(EditMsg::Clear(i)),
        }
    }
}

impl Drawn for PresetEdit {
    type Props = EditShows;
    const COMPONENT: fn(EditShows) -> Element = edit;

    fn props(&self, ctx: &Ctx) -> EditShows {
        let (overlay, listed) = (self.overlay(), self.rows(ctx));
        let rows = self.in_preset(ctx, |ctx| {
            let mut last = None;
            let row = |(section, id): (Section, RowId)| {
                let mut spec = row_spec(id, ctx, &[]);
                spec.header = (Some(section) != last).then(|| section.name());
                last = Some(section);
                spec.dot = overrides_row(id, &overlay);
                spec
            };
            listed.into_iter().map(row).collect()
        });
        // The button's name is data, in the frame's legend, never part of the message.
        let clear = button_name(HintKey::Tertiary, ctx.ui.glyphs);
        EditShows {
            hint: console::console_preset_editor_hint(clear),
            rows,
        }
    }
}
