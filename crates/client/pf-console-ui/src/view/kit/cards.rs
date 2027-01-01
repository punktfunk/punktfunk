//! A page's rows from data, in cards: what a [`SectionsPage`](super::SectionsPage) or a
//! [`ListPage`](super::ListPage) holds where its rows come and go, or where one of them is typed into.
//!
//! A row with a header starts a card of its own under that. The screen hears of a row by its place in
//! `rows`. A row's node is called by [`RowSpec::id`], as in a [`List`](super::List), so it keeps its
//! focus and its motion for as long as it keeps its id.
//!
//! Focus finds a row that is off as well: the page says beside it what it does.

use super::list::key;
use super::rows::{along_track, End, Line as Drawing};
use super::typing::{Typed, Typing};
use super::{Card, Heading};
use crate::anim::springs;
use crate::icons;
use crate::input::Key;
use crate::pointer::PointerKind;
use crate::render::Painted;
use crate::theme::corner;
use crate::view::prelude::*;
use crate::widgets::{Control, RowSpec};
use pf_client_core::menu_nav::MenuDir;
use std::cell::Cell;
use std::rc::Rc;

#[component]
pub(crate) fn RowCards(
    rows: Vec<RowSpec>,
    /// The row that has focus as the rows come. Without it none asks for it.
    #[props(default)]
    at: Option<usize>,
    /// Focus is outside of the rows as they come, and stays there. The page stands at row `at` all the
    /// same.
    #[props(default)]
    waits: bool,
    /// The rows take the place of others on their page, and arrive as those did.
    #[props(default)]
    anew: bool,
    /// The open text field. Its row is the one with the caret, and what is typed on a keyboard of
    /// the platform goes to `ontyped`.
    #[props(default)]
    typing: Option<Typing>,
    /// What the platform's keyboard is told that the open field is called and holds. Without it that is
    /// the row's label and value.
    #[props(default)]
    told: Option<(String, String)>,
    ontyped: Option<EventHandler<Typed>>,
    /// OK, a click or a tap on a row, also on one that is off.
    onpick: EventHandler<usize>,
    /// Left (−1) or right (1) on a row whose value steps. On any other row the step goes on.
    onadjust: Option<EventHandler<(usize, i32)>>,
    /// A press on a row's track, and how far along it, 0–1.
    onseek: Option<EventHandler<(usize, f32)>>,
    /// X on a row. Without it the event goes on up.
    ontertiary: Option<EventHandler<usize>>,
    onfocus: Option<EventHandler<usize>>,
) -> Element {
    let dots = rows.iter().any(|row| row.dot);
    let keys: Vec<_> = (0..rows.len()).map(|i| key(&rows, i)).collect();
    let mut cards: Vec<(Option<&'static str>, String, Vec<Element>)> = Vec::new();
    for (i, (mut row, id)) in rows.into_iter().zip(keys).enumerate() {
        let words = row.header.take();
        if words.is_some() || cards.is_empty() {
            cards.push((words, id.clone(), Vec::new()));
        }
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
        let enter = match anew {
            true => Enter::Anew(i),
            false => Enter::Row(i),
        };
        let row = rsx! {
            Line {
                key: "{id}",
                id, i, row, dots, input, enter,
                at: at == Some(i) && !waits,
                current: at == Some(i) && waits,
                onpick, onadjust, onseek, ontertiary, onfocus, ontyped,
            }
        };
        (cards.last_mut().expect("a card").2).push(row);
    }
    rsx! {
        for (words, id, rows) in cards {
            column { key: "{id}", fill: true,
                if let Some(words) = words {
                    Heading { words }
                }
                Card { {rows.into_iter()} }
            }
        }
    }
}

/// What a page draws for `row`. `dots`: a row of its list has a dot, and each leaves the room for one.
pub(super) fn drawing(row: RowSpec, dots: bool) -> Drawing {
    let end = match row.control {
        Control::Toggle(on) if !row.adjustable => End::Switch(on),
        _ if row.adjustable => End::Steps,
        _ => End::None,
    };
    let track = match row.control {
        Control::Slider(share) => Some(share),
        _ => None,
    };
    let (value, hint) = match row.value_dim {
        true => (None, row.value),
        false => (row.value, None),
    };
    Drawing {
        label: row.label,
        icon: row.icon.and_then(icons::by_name),
        value,
        hint,
        note: row.note,
        end,
        danger: row.danger,
        off: !row.enabled,
        track,
        dot: dots.then_some(row.dot),
        caret: row.caret,
        ..Drawing::default()
    }
}

/// One row, which runs again only when something of its own changed.
#[component]
fn Line(
    id: String,
    i: usize,
    row: RowSpec,
    dots: bool,
    at: bool,
    current: bool,
    input: Option<Input>,
    enter: Enter,
    onpick: EventHandler<usize>,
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
    let label = [Some(&row.label), row.value.as_ref(), row.note.as_ref()];
    let label: Vec<&str> = label.into_iter().flatten().map(String::as_str).collect();
    let label = label.join(", ");
    let steps = onadjust.filter(|_| row.adjustable);
    let stepped = (row.value.clone()).filter(|_| row.adjustable && !row.caret);
    let drawing = drawing(row, dots);
    let knob = match drawing.end {
        End::Switch(on) => Some(To(f64::from(u8::from(on)), springs::FOCUS.kc())),
        _ => None,
    };
    let seeks = onseek.filter(|_| drawing.track.is_some());
    let marked = drawing.icon.is_some();
    // What is typed or dragged is there at once. A field fades as it opens and as it closes.
    let open = use_hook(|| Rc::new(Cell::new(drawing.caret)));
    let turns = open.replace(drawing.caret) != drawing.caret;
    let crossfades = turns || drawing.track.is_none() && !drawing.caret;
    rsx! {
        paint {
            id,
            fill: true,
            focusable: corner::BLOCK,
            flush: true,
            autofocus: at,
            current,
            label,
            value: stepped,
            number: knob,
            crossfades,
            enter,
            painter: Painted::new(drawing),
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
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(i)),
            onmove: move |e: Event<MenuDir>| {
                let by = match *e.data() {
                    MenuDir::Left => -1,
                    MenuDir::Right => 1,
                    _ => return,
                };
                if let Some(f) = steps {
                    e.prevent_default();
                    f.call((i, by));
                }
            },
            onpointer: move |e: Event<Touched>| {
                let at = e.data();
                let on = along_track(at.x, at.width, dots, marked);
                if let (PointerKind::Press, Some(f), Some(to)) = (at.kind, seeks, on) {
                    f.call((i, to));
                }
            },
        }
    }
}
