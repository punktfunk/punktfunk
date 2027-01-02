//! What a screen keeps for its open text field, and what typing into it does.
//!
//! A screen holds a [`Typing`] for as long as a field is open and takes each [`Typed`] of its
//! [`List`](super::List) and [`Keyboard`](super::Keyboard) to [`Typing::step`]. The text itself stays
//! the screen's, and which keys show is the keyboard's.

use super::keyboard::Chord;
use crate::glyphs::Hint;
use crate::input::Key as Hard;
use crate::render::Input;
use crate::screens::{Device, Focus, Outbox, TextEntry};
use crate::widgets::{type_text, Entry, RowSpec};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::overlay_actions::SlotId;
use punktfunk_core::quic::v2::msg::Zeroizing;

/// An open text field: what it takes, and who types into it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Typing {
    /// Its keyboard is a number pad.
    pub(super) pad: bool,
    /// Its keyboard has the keys of a PC.
    pub(super) pc: bool,
    /// The device's own keyboard types, and the console draws none.
    pub(super) system: bool,
    secret: bool,
    digits: bool,
}

/// What a person did to an open field.
#[derive(Debug, PartialEq)]
pub(crate) enum Typed {
    /// OK or a press on the key of the drawn keyboard that types this.
    Key(char),
    /// The same on a key that only changes the keyboard: Shift, a modifier, or one that swaps the
    /// layers.
    Modifier,
    /// Keys for the host of a stream.
    Chord(Chord),
    /// A quick action of the keyboard row, and the modifiers that a key combination goes out with besides
    /// its own.
    Action(SlotId, Chord),
    /// The keyboard of a stream goes to the other edge of the screen.
    Flip,
    /// Text from a keyboard of the platform, or a whole word from an input method.
    Text(Zeroizing<String>),
    Delete,
    Done,
    /// Back, or a press outside of the keyboard. Focus goes back to the field.
    Close,
    /// Return or Escape on a hardware keyboard. It closes the field too, and there a screen may send
    /// focus on to the row that acts, so that the next Return does.
    Return,
    /// A step up or down goes to this key.
    Go(Focus),
}

impl Typed {
    /// What `key` of a hardware keyboard does to an open field. `None` leaves it to the shell.
    pub(super) fn of(key: Hard) -> Option<Typed> {
        match key {
            Hard::Backspace => Some(Typed::Delete),
            Hard::Return | Hard::Escape => Some(Typed::Return),
            _ => None,
        }
    }
}

impl Typing {
    /// A field that `device` may have its own keyboard for.
    pub(crate) fn new(device: &Device) -> Typing {
        Typing {
            system: device.system_keyboard,
            ..Typing::default()
        }
    }

    /// The same for a field that takes digits alone: the platform's keyboard may be a number pad.
    pub(crate) fn digits(device: &Device) -> Typing {
        Typing {
            digits: true,
            ..Typing::new(device)
        }
    }

    /// A PIN that shows as it is typed, on a number pad.
    pub(crate) fn code(device: &Device) -> Typing {
        Typing {
            pad: true,
            ..Typing::digits(device)
        }
    }

    /// A password. The console's own keyboard types it on every device, and nothing but the screen
    /// learns what is typed: Steam's keyboard has no password mode.
    pub(crate) fn secret() -> Typing {
        Typing {
            secret: true,
            ..Typing::default()
        }
    }

    /// A PIN: a password on a number pad.
    pub(crate) fn pin() -> Typing {
        Typing {
            pad: true,
            digits: true,
            ..Typing::secret()
        }
    }

    /// What a stream's host has open, on the keys of a PC.
    pub(crate) fn host() -> Typing {
        Typing {
            pc: true,
            ..Typing::default()
        }
    }

    /// The console's own keyboard types, on a tray at the foot of the screen.
    pub(crate) fn drawn(&self) -> bool {
        !self.system
    }

    /// Does what `typed` asks to `text`, which takes in a character where `admits` it. The answer is
    /// what the screen has left to do, and the pulse: a struck key, or the end where the text stays as
    /// it was, then the way the field closes.
    pub(crate) fn step(
        &self,
        typed: Typed,
        text: &mut String,
        admits: impl Fn(&str, char) -> bool,
        fx: &mut Outbox,
    ) -> (Entry, Option<MenuPulse>) {
        let struck = |ok: bool| {
            let pulse = match ok {
                true => MenuPulse::Key,
                false => MenuPulse::Boundary,
            };
            (Entry::Stay, Some(pulse))
        };
        match typed {
            Typed::Key(c) => {
                let was = text.len();
                type_text(text, c.encode_utf8(&mut [0; 4]), admits);
                struck(text.len() > was)
            }
            Typed::Modifier => struck(true),
            Typed::Text(typed) => {
                type_text(text, &typed, admits);
                (Entry::Stay, None)
            }
            Typed::Chord(_) | Typed::Action(..) | Typed::Flip => (Entry::Stay, None),
            Typed::Delete => struck(text.pop().is_some()),
            Typed::Done => (Entry::Done, Some(MenuPulse::Confirm)),
            Typed::Close | Typed::Return => (Entry::Close, Some(MenuPulse::Back)),
            Typed::Go(to) => {
                fx.focus = Some(to);
                (Entry::Stay, Some(MenuPulse::Move))
            }
        }
    }

    /// The legend while the field is open. `done` is what OK does where the device's keyboard types.
    pub(crate) fn hints(&self, device: &Device, done: &'static str) -> Vec<Hint> {
        let entry = match self.secret {
            true => TextEntry::secret(),
            false => TextEntry::default(),
        };
        entry.hints(device, done)
    }

    /// What the tree knows of the field that `row` shows.
    pub(super) fn input(&self, row: &RowSpec) -> Input {
        let text = row.value.clone().filter(|_| !row.value_dim);
        let mut text = text.unwrap_or_default();
        if self.digits {
            // The row of a PIN sets its digits apart.
            text.retain(|c| c != ' ');
        }
        Input {
            label: row.label.clone(),
            text: (!self.secret).then_some(text),
            digits: self.digits,
            system: self.system,
        }
    }
}
