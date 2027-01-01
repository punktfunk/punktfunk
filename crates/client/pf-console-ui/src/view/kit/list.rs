//! A list of rows.
//!
//! A screen hands over its rows as data, in the order they stand in, and hears of a row by its
//! place in them. What concerns every row is found in the data: the headings, the room for a dot,
//! which of two rows with one id is which. The tree moves the rest: focus is the cursor, the scroll
//! follows it, a finger drags and flings the rows, and a step past an end pushes them.
//!
//! A row's node is called by [`RowSpec::id`], so a step can take focus to it by that name. A row
//! keeps its focus and its motion for as long as it keeps its id, wherever it goes in the list. One
//! with a handle is carried there; any other is at its new place at once.

use super::row::{Heading, Row};
use super::typing::{Typed, Typing};
use crate::anim::springs;
use crate::input::Key;
use crate::pointer::PointerKind;
use crate::render::Painted;
use crate::theme::{corner, space};
use crate::view::prelude::*;
use crate::widgets::{dot_gutter, row_key, track_at, Control, RowSpec, ROW_MAX_W, TRAY_LEAD};
use pf_client_core::menu_nav::MenuDir;

/// The rows, in the form column. The list takes the height that is left on its screen.
#[component]
pub(crate) fn List(
    rows: Vec<RowSpec>,
    /// The row that has focus when the list comes. Without it that is the first one.
    #[props(default)]
    at: Option<usize>,
    /// Focus is outside of the list as it comes, and stays there. The list stands at row `at` all the
    /// same.
    #[props(default)]
    waits: bool,
    /// The rows run on under the shell's trays, at the top and at the bottom of the screen.
    #[props(default)]
    under: bool,
    /// The list stands in a card or a sheet that somebody else draws: its rows are as wide as that
    /// and stand close, without an outline of their own, and focus lies on a row's own edge.
    #[props(default)]
    card: bool,
    /// The list takes the place of another one on its screen, and its rows arrive as those did.
    #[props(default)]
    anew: bool,
    /// Nothing shows or says which row has focus, as while the screen waits for an answer.
    #[props(default)]
    hides_focus: bool,
    /// The height it keeps where a tray leaves less, as [`LIST_FLOOR`](crate::widgets::LIST_FLOOR).
    /// What yields over it then goes, and what lies under it covers its foot.
    #[props(default)]
    least: Option<f64>,
    /// The open text field. Its row is the one with the caret, and what is typed on a keyboard of
    /// the platform goes to `ontyped`.
    #[props(default)]
    typing: Option<Typing>,
    /// What the platform's keyboard is told that the open field is called and holds. Without it that is
    /// the row's label and value.
    #[props(default)]
    told: Option<(String, String)>,
    ontyped: Option<EventHandler<Typed>>,
    /// OK, a click or a tap on a row, also on one that is not enabled.
    onpick: EventHandler<usize>,
    /// A click or a tap on a row, where that is something else than OK.
    onpress: Option<EventHandler<usize>>,
    /// Left (−1) or right (1) on a row, which is the screen's then. Without it a form, a list with
    /// `ontyped`, ignores such a step, and any other list refuses it.
    onadjust: Option<EventHandler<(usize, i32)>>,
    /// A press on a slider's track, and how far along it, 0–1.
    onseek: Option<EventHandler<(usize, f32)>>,
    /// X on a row. Without it the event goes on up.
    ontertiary: Option<EventHandler<usize>>,
    /// Focus came to a row, also in a move whose pulse the screen's step then answers with. A row
    /// that focus stays on says nothing when its place changes: keep which one it is.
    onfocus: Option<EventHandler<usize>>,
) -> Element {
    let dots = dot_gutter(&rows, 1.0);
    let gap = if card {
        space::LIST_ROW_GAP
    } else {
        space::ROW_GAP
    };
    let keys: Vec<_> = (0..rows.len()).map(|i| key(&rows, i)).collect();
    let nodes = rows.into_iter().zip(keys).enumerate();
    let nodes = nodes.flat_map(|(i, (mut row, id))| {
        let enter = match anew {
            true => Enter::Anew(i),
            false => Enter::Row(i),
        };
        let heading = row.header.take().map(|words| {
            rsx! {
                paint {
                    key: "{id} heading",
                    painter: Painted::new(Heading { words, gap }),
                    enter,
                }
            }
        });
        let input = typing.filter(|_| row.caret).map(|t| {
            let shown = t.input(&row);
            match told.clone() {
                Some((label, text)) => Input {
                    label,
                    text: Some(text),
                    ..shown
                },
                None => shown,
            }
        });
        let row = rsx! {
            Line {
                key: "{id}",
                id, i, row, dots, card, input, enter,
                at: at == Some(i) && !waits,
                current: at == Some(i) && waits,
                onpick, onpress, onadjust, onseek, ontertiary, onfocus, ontyped,
            }
        };
        heading.into_iter().chain([row])
    });
    rsx! {
        scroll {
            grow: true,
            least,
            center: true,
            edge: !card,
            under: under.then_some(TRAY_LEAD),
            hides_focus,
            column {
                fill: true,
                max_width: (!card).then_some(ROW_MAX_W),
                gap,
                group: Group::Column,
                recoil: Recoil::Each(Axis::Vertical),
                {nodes}
            }
        }
    }
}

/// One row, which runs again only when something of its own changed.
#[component]
fn Line(
    id: String,
    i: usize,
    row: RowSpec,
    dots: f64,
    card: bool,
    at: bool,
    current: bool,
    input: Option<Input>,
    enter: Enter,
    onpick: EventHandler<usize>,
    onpress: Option<EventHandler<usize>>,
    onadjust: Option<EventHandler<(usize, i32)>>,
    onseek: Option<EventHandler<(usize, f32)>>,
    ontertiary: Option<EventHandler<usize>>,
    onfocus: Option<EventHandler<usize>>,
    ontyped: Option<EventHandler<Typed>>,
) -> Element {
    // Without an open field the listeners send nothing, and the event goes on up.
    let typed = ontyped.filter(|_| input.is_some());
    let system = typed.filter(|_| input.as_ref().is_some_and(|i| i.system));
    let tell = |to: Option<EventHandler<Typed>>, what: fn() -> Typed| {
        move |_: Event<()>| to.iter().for_each(|f| f.call(what()))
    };
    let knob = match row.control {
        Control::Toggle(on) => Some(To(f64::from(u8::from(on)), springs::FOCUS.kc())),
        _ => None,
    };
    let (track, carried) = (row.clone(), row.handle);
    rsx! {
        paint {
            id,
            focusable: if card { corner::SHEET_ROW } else { corner::BLOCK },
            flush: card,
            autofocus: at,
            current,
            label: row.spoken(),
            value: row.value.clone().filter(|_| row.adjustable),
            number: knob,
            painter: Painted::new(Row { spec: row, dots, card }),
            enter,
            glides: carried,
            input,
            ontext: move |e: Event<Zeroizing<String>>| {
                typed.iter().for_each(|f| f.call(Typed::Text((*e.data()).clone())));
            },
            onkey: move |e: Event<Key>| {
                if let Some((f, key)) = typed.zip(Typed::of(*e.data())) {
                    f.call(key);
                }
            },
            onsecondary: tell(system, || Typed::Done),
            onback: tell(system, || Typed::Close),
            ontertiary: move |_| ontertiary.iter().for_each(|f| f.call(i)),
            onactivate: move |_| onpick.call(i),
            onpress: move |_| onpress.iter().for_each(|f| f.call(i)),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(i)),
            onmove: move |e: Event<MenuDir>| {
                let by = match *e.data() {
                    MenuDir::Left => -1,
                    MenuDir::Right => 1,
                    _ => return,
                };
                if onadjust.is_some() || ontyped.is_some() {
                    e.prevent_default();
                }
                onadjust.iter().for_each(|f| f.call((i, by)));
            },
            onpointer: move |e: Event<Touched>| {
                let at = e.data();
                let on = track_at(&track, at.x, at.width, dots);
                if let (PointerKind::Press, Some(f), Some(to)) = (at.kind, onseek, on) {
                    f.call((i, to));
                }
            },
        }
    }
}

/// What finds row `i` again: its id, and for one with the id of a row above it how many there
/// are, or its place.
pub(super) fn key(rows: &[RowSpec], i: usize) -> String {
    match row_key(rows, i) {
        (Some(id), 0) => id,
        (id, n) => format!("{}#{n}", id.unwrap_or_default()),
    }
}
