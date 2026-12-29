//! A button: something a page does. It is a pill, 38 high, or 46 for a page's first action and
//! what stands beside it.
//!
//! A screen writes `Button { label, icon, onpress }`. `first` fills it with ink, for the one main
//! action of a page. `on_picture` is for one that lies on a cover or on a game's art. One that is
//! `off` takes no focus. One that is `loading` keeps its focus and its words, turns a spinner in
//! place of its icon and takes no press.

use super::pill::{Lead, Pill, Shrinks};
use crate::icons::Icon;
use crate::view::prelude::*;
use crate::widgets::{Look, Size};

#[component]
pub(crate) fn Button(
    label: String,
    icon: Option<Icon>,
    #[props(default)] first: bool,
    #[props(default)] large: bool,
    #[props(default)] on_picture: bool,
    #[props(default)] off: bool,
    #[props(default)] loading: bool,
    /// It stands in a row that does not scroll ([`Shrinks`]). The `first` one gives way last.
    #[props(default)]
    shrinks: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    /// Set, a press is OK only where this says that the button has focus, as for a [`Pill`].
    aims: Option<bool>,
    /// OK, a click or a tap.
    onpress: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let look = match (first && !off, on_picture) {
        (true, _) => Look::First,
        (false, true) => Look::Picture,
        (false, false) => Look::Quiet,
    };
    let lead = match loading {
        true => Some(Lead::Spinner),
        false => icon.map(Lead::Icon),
    };
    let marked = lead.is_some();
    let size = if large { Size::Large } else { Size::Control };
    let pill = rsx! {
        Pill {
            size,
            look,
            label,
            lead,
            off,
            id,
            autofocus,
            aims,
            onpress: move |()| onpress.iter().filter(|_| !loading).for_each(|f| f.call(())),
            onfocus,
        }
    };
    match shrinks {
        true => rsx! { Shrinks { size, marked, last: first, {pill} } },
        false => pill,
    }
}
