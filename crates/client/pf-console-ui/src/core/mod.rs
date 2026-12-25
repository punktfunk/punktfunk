//! What the console decides, apart from what it draws.
//!
//! [`Events`] reads the shared slots the service and the host write into and says what is new, each
//! change once, and which deadline has come. [`crate::shell::Shell`] calls it on every input and
//! before every frame, and acts on each event in turn.
//!
//! A concern that goes through phases has a file here: its state, and one `step` that takes the
//! state and an event to the next state and says as [`Effect`]s what the shell is to do. A step
//! reads no clock, no shared slot and no bus: what it goes by is in the event.
//!
//! Nothing here names Skia, the component library, the renderer or a view:
//! `scripts/ci/check-console-layers.sh` fails on one that does.

pub(crate) mod order;
pub(crate) mod status;
mod sync;
mod timers;

use crate::model::ConsoleCmd;

pub(crate) use sync::{Event, Events, Now};
pub(crate) use timers::Timer;

/// What a step has the shell do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    Send(ConsoleCmd),
    /// The timer ends this many seconds from now, whenever it was to end before.
    After(Timer, f64),
    /// Change order's screen opens over what shows, or closes.
    ShowOrder,
    CloseOrder,
}
