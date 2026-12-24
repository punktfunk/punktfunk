//! What a preset's screens look like.

use super::{Item, MenuMsg, PresetMenu, ITEMS};
use crate::screens::Ctx;
use crate::view::kit::List;
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::{client, console};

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
