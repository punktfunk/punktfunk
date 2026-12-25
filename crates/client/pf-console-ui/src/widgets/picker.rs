//! The action catalogue as a modal list on a sheet: a ring slot's pick in the ring editor,
//! and a shortcut's action.

use crate::glyphs::{Hint, HintKey};
use crate::pointer::{Pointer, PointerKind};
use crate::theme::{Fonts, Frame};
use crate::widgets::sheet::{self, Look, Shape, Sheet};
use crate::widgets::{ListMsg, MenuList, RowSpec};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{CatalogueEntry, CatalogueGroup};
use skia_safe::{Canvas, Rect};

/// The picker's card width, and the height its list takes, dp: a row each and the list's air.
const PICKER_W: f64 = 520.0;
const PICKER_ROW: f64 = 50.0;
const PICKER_AIR: f64 = 36.0;

/// The action catalogue as a modal list over the screen: a ring slot's pick, and a
/// shortcut's action (`screens::shortcuts`).
pub(crate) struct Picker {
    list: MenuList,
    rows: Vec<(String, RowSpec)>,
    rect: Rect,
}

/// What a picker event came to.
pub(crate) enum Picked {
    Stay(Option<MenuPulse>),
    Chose(String),
    Closed,
}

impl Picker {
    /// `groups` as rows, `current`'s marked and under the cursor.
    pub(crate) fn new(groups: Vec<CatalogueGroup>, current: &str) -> Picker {
        let mut rows: Vec<(String, RowSpec)> = Vec::new();
        let mut cursor = 0;
        for group in groups {
            for (i, entry) in group.entries.into_iter().enumerate() {
                let CatalogueEntry { id, label, note } = entry;
                let is_current = id == current;
                let now = pf_l10n::console::console_ring_picker_current();
                let value = match (is_current, note.is_empty()) {
                    (true, true) => now.to_string(),
                    // Two messages side by side; the dot is a list separator.
                    (true, false) => format!("{now} · {note}"),
                    (false, _) => note,
                };
                let mut r = RowSpec::field(label, value, "");
                r.adjustable = false;
                if i == 0 {
                    r.header = Some(group.title);
                }
                if is_current {
                    cursor = rows.len();
                }
                rows.push((id, r));
            }
        }
        let mut list = MenuList::new();
        list.jump_to(cursor);
        Picker {
            list,
            rows,
            rect: Rect::new_empty(),
        }
    }

    pub(crate) fn list(&self) -> &MenuList {
        &self.list
    }

    /// The rows, each with its entry's id.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> &[(String, RowSpec)] {
        &self.rows
    }

    fn chosen(&self) -> Picked {
        match self.rows.get(self.list.cursor) {
            Some((id, _)) => Picked::Chose(id.clone()),
            None => Picked::Closed,
        }
    }

    pub(crate) fn menu(&mut self, ev: MenuEvent) -> Picked {
        if ev == MenuEvent::Back {
            return Picked::Closed;
        }
        let (msg, pulse) = self.list.menu(ev, self.rows.len());
        match msg {
            ListMsg::Activate => self.chosen(),
            ListMsg::Adjust(_) => Picked::Stay(Some(MenuPulse::Boundary)),
            ListMsg::None => Picked::Stay(pulse),
        }
    }

    /// Modal: every pointer event is the picker's. A press outside the card closes it.
    pub(crate) fn pointer(&mut self, p: Pointer) -> Picked {
        if p.hits(self.rect) || matches!(p.kind, PointerKind::Scroll { .. }) {
            let (msg, pulse) = self.list.pointer(p, self.rows.len());
            return match msg {
                ListMsg::Activate => self.chosen(),
                _ => Picked::Stay(pulse),
            };
        } else if p.press() {
            return Picked::Closed;
        }
        Picked::Stay(None)
    }

    pub(crate) fn hints() -> Vec<Hint> {
        use pf_l10n::common as m;
        vec![
            Hint::new(HintKey::Confirm, m::common_choose()),
            Hint::new(HintKey::Back, m::common_cancel()),
        ]
    }

    /// The list on a sheet centred in `rect`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        rect: Rect,
        fonts: &Fonts,
        k: f64,
        dt: f64,
    ) {
        let specs: Vec<RowSpec> = self.rows.iter().map(|(_, r)| r.clone()).collect();
        let s = Sheet {
            title: None,
            tag: None,
            hints: &[],
            width: PICKER_W,
            height: self.rows.len() as f64 * PICKER_ROW + PICKER_AIR,
            look: Look::Modal,
            shape: Shape::Rows,
        };
        let list = &mut self.list;
        let (card, _) = sheet::draw(canvas, ui, fonts, rect, &s, k, |ui, inner| {
            list.render(canvas, ui, inner, &specs, fonts, k, dt, true);
        });
        self.rect = card;
    }
}
