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

pub(crate) mod connect;
pub(crate) mod games;
pub(crate) mod hold;
pub(crate) mod order;
pub(crate) mod pair;
pub(crate) mod seat;
pub(crate) mod status;
mod sync;
mod timers;
pub(crate) mod wake;

use crate::model::{ConsoleCmd, HostRow, WakeStatus};
use crate::screens::ConnectIntent;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::sides::SideId;

pub(crate) use sync::{Event, Events, Now, Stage};
pub(crate) use timers::Timer;

/// What a step has the shell do.
#[derive(Clone, Debug)]
pub(crate) enum Effect {
    Send(ConsoleCmd),
    Toast(ToastKind, String),
    /// This plays in the hands of the person who waits for it.
    Cue(MenuPulse),
    /// The timer ends this many seconds from now, whenever it was to end before.
    After(Timer, f64),
    /// Change order's screen opens over what shows, or closes.
    ShowOrder,
    CloseOrder,
    /// The Pair screen on top closes, or says why its pairing failed.
    ClosePair,
    PairFailed(String),
    /// The Games tab comes to the front with this host's shelf.
    OpenShelf(Box<HostRow>),
    /// A fresh shelf of this host takes the place of the Games root.
    RenewShelf(Box<HostRow>),
    /// The shared slot holds this wake card now, or none.
    PutWake(Option<WakeStatus>),
    /// A connect begins.
    Connect(Box<ConnectIntent>),
    /// Everyone on this side moves to that one, which plays on the connect's host.
    Join(SideId),
    /// The picker opens, to say who plays.
    Pick(Box<connect::Pick>),
    /// Who plays is settled: the profile's seat decides the dial.
    Seat(Box<ConnectIntent>),
    /// The next dial is the one retry of a refused profile.
    LastTry,
    /// A dial that is out is taken back.
    CancelDial,
    /// The stream shows, with the console off it.
    ShowStream,
    /// What the host's status said until now is about another launch.
    ReadsFromNow,
    /// The question "Play on this device instead?", with this body, over the connect.
    AskTakeOver(Box<ConnectIntent>, String),
    /// The connect dials as it stands.
    Dial(Box<ConnectIntent>),
    /// The password or PIN prompt for the connect's profile, with a line under its field.
    Prompt(Box<ConnectIntent>, Option<String>),
    /// What a wake of a seat, or an ask for this host's profiles, left untaken is dropped.
    DropSeatWake,
    DropProfiles(String),
}

impl Effect {
    pub(crate) fn error(line: String) -> Effect {
        Effect::Toast(ToastKind::Error, line)
    }
}

/// By what they say of themselves: a [`ConnectIntent`] has no other equality.
#[cfg(test)]
impl PartialEq for Effect {
    fn eq(&self, other: &Effect) -> bool {
        format!("{self:?}") == format!("{other:?}")
    }
}

/// Toast severity: mark plus hairline. Error is the one kind that must not
/// take its colour from the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    /// Failure. Colour is fixed: a pale field's accent can be mint or orange.
    Error,
}

/// The full-screen card that owns input: the connect's phase, else the wake card, else the
/// speed test, else the pad session. A woken host goes on to connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Takeover {
    Launching,
    /// A title plays on this device: nothing to press until the card is up.
    PlayingHere,
    Asking,
    SeatWait,
    Connecting,
    Wake,
    Speed,
    /// This device is a controller for a host: its pads go there, not to the console.
    Controller,
}
