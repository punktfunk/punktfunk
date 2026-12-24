//! What a screen keeps for its open text field, and what typing into it does.
//!
//! A screen holds a [`Typing`] for as long as a field is open and takes each [`Typed`] of its
//! [`List`](super::List) and [`Keyboard`](super::Keyboard) to [`Typing::step`]. The text itself stays
//! the screen's. Which key has focus is the tree's.

use crate::glyphs::Hint;
use crate::input::Key as Hard;
use crate::render::Input;
use crate::screens::{Device, Focus, Outbox, TextEntry};
use crate::widgets::{strike, type_text, Entry, Key, KeyMsg, Layer, RowSpec};
use pf_client_core::menu_nav::MenuPulse;
use punktfunk_core::quic::v2::msg::Zeroizing;

/// An open text field: which keys its keyboard shows, and who types into it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Typing {
    pub(super) layer: Layer,
    /// Shift is armed: the next letter types as a capital and disarms it.
    pub(super) shift: bool,
    /// The device's own keyboard types, and the console draws none.
    pub(super) system: bool,
    secret: bool,
    digits: bool,
}

/// What a person did to an open field.
#[derive(Debug, PartialEq)]
pub(crate) enum Typed {
    /// OK or a press on a key of the drawn keyboard.
    Key(Key),
    /// Text from a keyboard of the platform, or a whole word from an input method.
    Text(Zeroizing<String>),
    Delete,
    Done,
    /// Back, or a press outside of the keyboard. Focus goes back to the field.
    Close,
    /// Return or Escape on a hardware keyboard. It closes the field too, and there a screen may send
    /// focus on to the row that acts, so that the next Return does.
    Return,
    /// A step up or down goes to the key called this.
    Go(String),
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

    /// A password. The console's own keyboard types it on every device, and nothing but the screen
    /// learns what is typed: Steam's keyboard has no password mode.
    #[cfg_attr(not(test), allow(dead_code))]
    // No screen with a password is drawn from a component yet.
    pub(crate) fn secret() -> Typing {
        Typing {
            secret: true,
            ..Typing::default()
        }
    }

    /// A PIN: a password on a number pad.
    #[cfg_attr(not(test), allow(dead_code))] // As above.
    pub(crate) fn pin() -> Typing {
        Typing {
            layer: Layer::Pad,
            digits: true,
            ..Typing::secret()
        }
    }

    /// Does what `typed` asks to `text`, which takes in a character where `admits` it. The answer is
    /// what the screen has left to do, and the pulse.
    pub(crate) fn step(
        &mut self,
        typed: Typed,
        text: &mut String,
        admits: impl Fn(&str, char) -> bool,
        fx: &mut Outbox,
    ) -> (Entry, Option<MenuPulse>) {
        let stay = |ok: bool| {
            let pulse = match ok {
                true => MenuPulse::Move,
                false => MenuPulse::Boundary,
            };
            (Entry::Stay, Some(pulse))
        };
        let done = (Entry::Done, Some(MenuPulse::Confirm));
        match typed {
            Typed::Key(key) => match strike(key, &mut self.shift, &mut self.layer) {
                (KeyMsg::Type(c), _) => {
                    let was = text.len();
                    type_text(text, c.encode_utf8(&mut [0; 4]), admits);
                    stay(text.len() > was)
                }
                (KeyMsg::Backspace, _) => stay(text.pop().is_some()),
                (KeyMsg::Done, _) => done,
                (KeyMsg::None, pulse) => (Entry::Stay, pulse),
            },
            Typed::Text(typed) => {
                type_text(text, &typed, admits);
                (Entry::Stay, None)
            }
            Typed::Delete => stay(text.pop().is_some()),
            Typed::Done => done,
            Typed::Close | Typed::Return => (Entry::Close, Some(MenuPulse::Confirm)),
            Typed::Go(key) => {
                fx.focus = Some(Focus::On(key));
                stay(true)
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
