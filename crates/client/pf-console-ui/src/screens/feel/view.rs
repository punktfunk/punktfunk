//! The cues as a list. One that says how far along its row stands shows that on a track.

use super::{FeelScreen, Msg};
use crate::screens::Ctx;
use crate::view::kit::{ListPage, RowCards};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuPulse;

fn view(_: ()) -> Element {
    let rows = MenuPulse::ALL.map(|cue| match cue {
        MenuPulse::Adjust(at) => RowSpec::slider(cue.name(), at.to_string(), f32::from(at) / 100.0),
        _ => RowSpec::action(cue.name(), true),
    });
    // A step to either side plays the cue as OK does.
    let rows = rows.map(|row| RowSpec {
        adjustable: true,
        ..row
    });
    rsx! {
        ListPage {
            RowCards {
                rows: rows.to_vec(),
                onpick: |i| send(Msg(i)),
                onadjust: |(i, _)| send(Msg(i)),
            }
        }
    }
}

impl Drawn for FeelScreen {
    type Props = ();
    const COMPONENT: fn(()) -> Element = view;

    fn props(&self, _: &Ctx) {}
}
