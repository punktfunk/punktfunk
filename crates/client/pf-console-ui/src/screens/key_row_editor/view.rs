//! What the editor of the keyboard row looks like: the buttons on as many lines as they need, each
//! with the short word it is known by, then the plus. The picker of the ring's editor and the keys
//! of a key combination lie over them.

use super::{names, KeyRowEditorScreen, Msg, Over, ADD};
use crate::icons::{self, Icon};
use crate::screens::Ctx;
use crate::theme::{space, Tone, Type};
use crate::view::kit::{named, KeyTray, Lead, ListPage, Named, Picker, Pill};
use crate::view::{prelude::*, Drawn};
use pf_client_core::menu_nav::MenuDir;
use pf_client_core::overlay_actions::{
    key_legend, key_vk, short_label, slot_icon, CatalogueGroup, OverlayConfig, RowSlot, SlotId,
    CHORD_MODIFIERS, KEY_GRID,
};
use pf_l10n::{client as c, common};

/// A button as the page shows it.
#[derive(Clone, PartialEq)]
pub(crate) struct Face {
    id: String,
    pub(super) words: String,
    pub(super) icon: Option<Icon>,
}

#[component]
pub(crate) fn View(
    /// The buttons in order, and then the plus.
    faces: Vec<Face>,
    lifted: Option<usize>,
    /// What the button can do, and what it does.
    picker: Option<(Vec<CatalogueGroup>, String)>,
    /// The keys are up, with the one that the button is.
    keys: Option<Vec<&'static str>>,
) -> Element {
    let tray = keys.map(|chosen| {
        rsx! {
            KeyTray {
                keys: keys_and_modifiers(),
                at: chosen.first().map(|key| key.to_string()),
                chosen,
                onpick: |key| send(Msg::Key(key)),
                onclose: |()| send(Msg::Close),
            }
        }
    });
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onsecondary: |_| send(Msg::Lift),
            onback: move |_| if lifted.is_some() { send(Msg::PutDown) },
            onmove: |e: Event<MenuDir>| match *e.data() {
                dir @ (MenuDir::Left | MenuDir::Right) => send(Msg::Along(dir)),
                MenuDir::Up | MenuDir::Down => {}
            },
            ListPage { keys: rsx! { {tray} },
                text { style: Type::BODY, tone: Tone::SECOND, {c::ring_row_hint()} }
                // A button that is carried and those that make room go to their places.
                row { fill: true, wraps: true, gap: space::CONTROL_GAP, moves_children: true,
                    for (i, Face { id, words, icon }) in faces.into_iter().enumerate() {
                        // A name that is longer than the line is cut.
                        column { key: "{id}", least: 0.0, enter: Enter::Cell(i),
                            Pill {
                                id,
                                label: words,
                                lead: icon.map(Lead::Icon),
                                chosen: (lifted == Some(i)).then_some(true),
                                onpress: move |()| send(Msg::Choose(i)),
                                onfocus: move |()| send(Msg::On(i)),
                            }
                        }
                    }
                }
            }
            if let Some((groups, current)) = picker {
                Picker {
                    groups,
                    current,
                    onpick: |id| send(Msg::Pick(id)),
                    onclose: |()| send(Msg::Close),
                }
            }
        }
    }
}

/// The keys of a key combination. The modifiers stand before Space, as on a keyboard.
fn keys_and_modifiers() -> Named {
    let [rows @ .., foot] = &KEY_GRID;
    let foot = [&CHORD_MODIFIERS, *foot].concat();
    let mut rows = rows.to_vec();
    rows.push(&foot);
    named(&rows, key_legend)
}

/// The keycap's word, the key combination's name or else its keys, or the short word and the icon
/// that the action has on the ring.
fn face(id: String, slot: &RowSlot, cfg: &OverlayConfig) -> Face {
    let (words, icon) = match slot {
        RowSlot::Key(name) => (key_legend(name), None),
        RowSlot::Action(slot) => {
            let name = match slot {
                SlotId::Shortcut(id) => cfg.shortcut(id).map(|combo| combo.label.clone()),
                _ => None,
            };
            let name = name.filter(|name| !name.is_empty());
            let icon = slot_icon(&slot.id(), false).and_then(icons::by_name);
            (name.unwrap_or_else(|| short_label(cfg, slot)), icon)
        }
    };
    Face { id, words, icon }
}

impl Drawn for KeyRowEditorScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let cfg = self.cfg(ctx);
        let row = self.row(ctx);
        let buttons = names(&row).into_iter().zip(&row);
        let mut faces: Vec<Face> = buttons.map(|(id, slot)| face(id, slot, &cfg)).collect();
        faces.push(Face {
            id: ADD.into(),
            words: common::common_add().into(),
            icon: Some(icons::PLUS),
        });
        let keys = || {
            let key = match self.button(ctx) {
                Some(RowSlot::Key(name)) => key_vk(&name),
                _ => None,
            };
            // A key can be stored under another name than the tray's: both mean one key code.
            let all = keys_and_modifiers().into_iter().flatten().map(|key| key.0);
            all.filter(|name| key.is_some() && key_vk(name) == key)
                .collect()
        };
        ViewProps {
            faces,
            lifted: self.lifted,
            picker: (self.over == Some(Over::Actions)).then(|| self.actions(ctx)),
            keys: (self.over == Some(Over::Keys)).then(keys),
        }
    }
}
