//! What a preset's screens look like.

use super::super::settings::rows::{detail, overrides_row, row_spec, TABS};
use super::super::settings::view::{page, Shows};
use super::{Item, MenuMsg, NameMsg, Starter, ITEMS, SAVE};
use super::{PresetEdit, PresetMenu, PresetName, PresetStarter};
use crate::screens::Ctx;
use crate::theme::{Tone, Type};
use crate::view::kit::{Button, Choices, Typing, TypingPage};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::{client, common, console};

// --- the menu --------------------------------------------------------------------------------

/// What the menu goes by.
#[derive(Clone, PartialEq)]
pub(crate) struct MenuShows {
    pub(super) title: String,
    armed: bool,
    /// Which half second of the console's clock it is. A screen reads the catalog no more often
    /// than that ([`crate::store::SettingsStore::presets`]).
    half: u64,
}

fn menu(MenuShows { title, armed, .. }: MenuShows) -> Element {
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
        Choices {
            title,
            rows: ITEMS.map(row).to_vec(),
            onpick: |i| send(MenuMsg::Choose(i)),
            onfocus: |i| send(MenuMsg::On(i)),
            onclose: |()| send(MenuMsg::Close),
        }
    }
}

impl Drawn for PresetMenu {
    type Props = MenuShows;
    const COMPONENT: fn(MenuShows) -> Element = menu;

    fn props(&self, ctx: &Ctx) -> MenuShows {
        MenuShows {
            title: console::console_preset_title(&self.name),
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
        Choices {
            title: client::preset_new_title(),
            rows: STARTERS.map(row).to_vec(),
            onpick: |i: usize| send(Some(STARTERS[i])),
            onclose: |()| send(None::<Starter>),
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
    name: String,
    words: String,
    /// What the row that saves is called, and whether there is a name to save.
    save: (&'static str, bool),
    typing: Option<Typing>,
}

fn name(shows: NameShows) -> Element {
    let NameShows {
        name,
        words,
        save: (save, on),
        typing,
    } = shows;
    rsx! {
        TypingPage {
            heading: client::preset_name().to_owned(),
            text: name,
            hint: client::preset_name_placeholder().to_owned(),
            typing,
            ontyped: |typed| send(NameMsg::Typed(typed)),
            onopen: |()| send(NameMsg::Open),
            text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
            row {
                Button {
                    id: SAVE, label: save, first: true, large: true, off: !on,
                    onpress: |()| send(NameMsg::Save),
                }
            }
        }
    }
}

impl Drawn for PresetName {
    type Props = NameShows;
    const COMPONENT: fn(NameShows) -> Element = name;

    fn props(&self, _: &Ctx) -> NameShows {
        let save = match self.id {
            Some(_) => common::common_save(),
            None => common::common_create(),
        };
        let words = self.error.as_deref();
        NameShows {
            name: self.name.clone(),
            words: words.unwrap_or(console::console_preset_name_hint()).into(),
            save: (save, !self.name.trim().is_empty()),
            typing: self.open,
        }
    }
}

// --- the settings ----------------------------------------------------------------------------

impl Drawn for PresetEdit {
    type Props = Shows;
    const COMPONENT: fn(Shows) -> Element = page;

    fn props(&self, ctx: &Ctx) -> Shows {
        let overlay = self.overlay();
        let (sections, tab) = self.sections(&self.rows(ctx));
        let (ids, at) = self.shown(ctx);
        self.in_preset(ctx, |ctx| Shows {
            sections: (sections.iter().map(|i| TABS[*i].0.name().into())).collect(),
            tab,
            strip: self.strip,
            rows: (ids.iter())
                .map(|id| RowSpec {
                    header: None,
                    dot: overrides_row(*id, &overlay),
                    ..row_spec(*id, ctx, &[])
                })
                .collect(),
            at,
            words: (ids.get(at)).map_or_else(String::new, |id| detail(*id, ctx).into_owned()),
            ..Shows::default()
        })
    }
}
