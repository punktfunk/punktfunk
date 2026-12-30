//! The sheet of what can be done with a title: its rows, beside the cover that it belongs to.

use super::{Action, Msg, Open, Spot, TitleMenu};
use crate::render::{Tree, PLATE_OUTSET};
use crate::screens::Ctx;
use crate::theme::{size, space};
use crate::view::kit::{End, Place, Row, Sheet};
use crate::view::prelude::*;
use crate::widgets::sheet::Shape;

/// From the side of a cover to the sheet: the focus plate, and air.
const BESIDE: f64 = 22.0;

/// A row of the sheet, by what it is called in the tree.
#[derive(Clone, PartialEq)]
pub(crate) struct Choice {
    id: String,
    label: String,
    opens: bool,
    /// It loses what the player cannot get back.
    pub(super) danger: bool,
}

/// The rows and the presets are a sheet each, and one gives way to the other. Each opens on its first
/// row, which after the presets is the one that led there. `at` is a sheet's top left corner. Without
/// one it hangs at the right of the page.
#[component]
pub(crate) fn View(heading: Option<String>, rows: Vec<Choice>, at: Option<(f64, f64)>) -> Element {
    let place = at.map_or(Place::Hung, |(x, y)| Place::At(x, y));
    let sheet = std::iter::once((heading, rows));
    rsx! {
        for (title, rows) in sheet {
            Sheet {
                key: "{title.is_some()}",
                title,
                width: size::MENU_W,
                shape: Shape::Menu,
                place,
                onclose: |()| send(Msg::Close),
                scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                    for (i, row) in rows.into_iter().enumerate() {
                        Row {
                            key: "{row.id}",
                            id: row.id,
                            low: true,
                            autofocus: i == 0,
                            danger: row.danger,
                            label: row.label,
                            end: if row.opens { End::Opens } else { End::None },
                            onpick: move |()| send(Msg::Choose(i)),
                            onfocus: move |()| send(Msg::On(i)),
                        }
                    }
                }
            }
        }
    }
}

impl TitleMenu {
    pub(super) fn choice(&self, a: Action, ctx: &Ctx) -> Choice {
        Choice {
            id: a.id(),
            label: self.label(a, ctx),
            opens: matches!(
                a,
                Action::PlayWith | Action::TitleDetails | Action::HomeRows
            ),
            danger: a.destructive() && self.armed == Some(a),
        }
    }
}

impl Open {
    /// What [`View`] shows, while the sheet is up.
    pub(crate) fn props(&self, ctx: &Ctx) -> Option<ViewProps> {
        let menu = self.menu.as_ref()?;
        let rows = menu.rows(ctx);
        Some(ViewProps {
            heading: menu.heading(),
            rows: rows.into_iter().map(|a| menu.choice(a, ctx)).collect(),
            at: self.spot,
        })
    }

    /// Where the sheet stands on the page called `page`, as the last frame at `k` left it in `tree`. One
    /// that is up stays: what has focus then is a row of its own.
    pub(crate) fn spot(&self, page: &str, k: f64, tree: &Tree) -> Option<Spot> {
        if self.is_up() {
            return self.spot;
        }
        let (beside, page) = (tree.drawn(tree.on()?)?, tree.room_from(page)?);
        let x = f64::from(beside.right - page.left) / k + BESIDE;
        let y = f64::from(beside.top - page.top) / k - f64::from(PLATE_OUTSET);
        Some((x, y))
    }
}
