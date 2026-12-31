//! A tray of named keys at the foot of a screen: a keyboard's keys by name, or a pad's buttons.
//!
//! A screen draws it while a player picks one. It is a [`modal`](crate::render::Attr::Modal) node, as
//! the [`Keyboard`](super::Keyboard) is. A key that is in use is filled with ink.

use super::keyboard::{Lifted, Tray, Where, SLOT_GAP};
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::{draw_name, name_w, RowSpec, NAMES_W, NAME_GAP, NAME_KEY_H, TRAY_PAD};
use skia_safe::{Canvas, Rect};

/// Rows of keys, each a stored name and the legend it shows.
pub(crate) type Named = Vec<Vec<(&'static str, String)>>;

/// The keys of `grid`, each with its legend.
pub(crate) fn named(grid: &[&[&'static str]], legend: impl Fn(&str) -> String) -> Named {
    let row = |row: &&[&'static str]| row.iter().map(|n| (*n, legend(n))).collect();
    grid.iter().map(row).collect()
}

/// The tray, last in the screen's column. It rises as it comes and goes back down as it leaves.
/// Its keys keep their height. Over a list that keeps [`LIST_FLOOR`] of a low screen, it covers the
/// end of that.
///
/// [`LIST_FLOOR`]: crate::widgets::LIST_FLOOR
#[component]
pub(crate) fn KeyTray(
    keys: Named,
    /// The keys that are in use already.
    #[props(default)]
    chosen: Vec<&'static str>,
    /// The row that the keys are for, which then stands over them. It has an id.
    #[props(default)]
    row: Option<RowSpec>,
    /// The key that has focus first. Without it, or where no key is called this, the first one.
    at: Option<String>,
    onpick: EventHandler<&'static str>,
    /// Y, Back or a press that is on no key.
    onclose: EventHandler<()>,
) -> Element {
    let rows = keys.len() as f64;
    let height = rows * NAME_KEY_H + (rows - 1.0) * NAME_GAP + 2.0 * TRAY_PAD;
    // A row over the keys has that space under it.
    let air = if row.is_some() { 0.0 } else { SLOT_GAP };
    let all = || keys.iter().flatten().map(|key| key.0);
    let on = all()
        .find(|key| at.as_deref() == Some(key))
        .or(all().next());
    // Every row is as wide as the widest, so on a narrow screen all keys and gaps narrow alike.
    let side = |r: usize| {
        let (keys, row) = (keys.clone(), r);
        rsx! { paint { least: 0.0, painter: Painted::new(Side { keys, row }) } }
    };
    rsx! {
        if let Some(row) = row {
            Lifted { row, width: NAMES_W }
        }
        column { fill: true, height: height + air, least: 0.0,
            column { height, pin: Pin { x: Align::Fill, y: Align::End, air: 0.0 },
                Tray {
                    height, least: height, width: NAMES_W, gap: NAME_GAP, place: Where::Screen,
                    ondone: onclose, onclose, onbeside: onclose,
                    for (r, row) in keys.iter().enumerate() {
                        row { key: "{r}", height: NAME_KEY_H, line: true,
                            column { grow: true }
                            {side(r)}
                            for (c, (name, legend)) in row.iter().cloned().enumerate() {
                                paint {
                                    key: "{name}",
                                    id: "key {name}",
                                    least: 0.0,
                                    focusable: corner::CONTROL,
                                    // The rim inside a filled key's edge would not show.
                                    flush: !chosen.contains(&name),
                                    autofocus: on == Some(name),
                                    label: "{legend}",
                                    painter: Painted::new(Name { legend, chosen: chosen.contains(&name) }),
                                    onactivate: move |_| onpick.call(name),
                                }
                                if c + 1 < row.len() {
                                    column { width: NAME_GAP, least: 0.0 }
                                }
                            }
                            {side(r)}
                            column { grow: true }
                        }
                    }
                }
            }
        }
    }
}

/// A key as wide as its name.
#[derive(PartialEq)]
struct Name {
    legend: String,
    chosen: bool,
}

impl Painter for Name {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        (name_w(fonts, &self.legend, k) as f32, NAME_KEY_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        draw_name(
            canvas,
            ui,
            fonts,
            &self.legend,
            self.chosen,
            rect,
            look.room.width().into(),
            k,
        );
    }
}

/// The air at both ends of a row, up to where the widest row ends.
#[derive(PartialEq)]
struct Side {
    keys: Named,
    row: usize,
}

impl Painter for Side {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let wide = |row: &Vec<(&str, String)>| {
            let keys = row.iter().map(|(_, legend)| name_w(fonts, legend, k));
            keys.sum::<f64>() + NAME_GAP * (row.len() as f64 - 1.0)
        };
        let widest = self.keys.iter().map(wide).fold(0.0, f64::max);
        (((widest - wide(&self.keys[self.row])) / 2.0) as f32, 0.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}
