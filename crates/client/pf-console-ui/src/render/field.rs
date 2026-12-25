//! The open text field: the node that what a person types goes to ([`super::Attr::Input`]).
//!
//! A field is open while its node has that attribute, and focus says nothing about it: with a pad,
//! focus is on the keys of the drawn keyboard. Of several the first in the tree is open.
//!
//! What is typed goes to that node's listeners, and from there up as every event does. The tree
//! keeps none of it: the owner takes a letter in or not and hands back what the field shows.
//! [`Tree::field`] is what the platform's keyboard needs to know.

use super::tree::Tree;
use super::{Event, Fire};
use crate::input::Key;
use punktfunk_core::quic::v2::msg::Zeroizing;
use skia_safe::Rect;
use taffy::NodeId;

/// What an open field holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Input {
    /// What it is called.
    pub(crate) label: String,
    /// `None` for a secret: only its owner knows what it holds.
    pub(crate) text: Option<String>,
    /// It takes digits alone, so the platform may show a number pad.
    pub(crate) digits: bool,
    /// The platform's own keyboard types into it, and the console draws none. Then a pad's OK is a
    /// [`Event::Secondary`] for it, as on the drawn keyboard's Done, Back is for it too, every other
    /// menu event goes nowhere, and no node shows focus.
    pub(crate) system: bool,
}

/// The open field as the last frame drew it.
#[derive(Debug, PartialEq)]
pub(crate) struct Field<'a> {
    pub(crate) input: &'a Input,
    /// Where it is drawn, or the node that lifts it ([`super::Attr::Lifts`]), in the pixels of the
    /// surface, counted from its corner. Empty before a frame.
    pub(crate) rect: Rect,
    /// How far from the left of `rect` its caret stands, px, once its painter has said so
    /// ([`crate::theme::Frame::caret`]).
    pub(crate) caret: Option<f32>,
}

impl Tree {
    fn open(&self) -> Option<NodeId> {
        let open = self.find(self.root(), &|n| n.input.is_some());
        open.filter(|_| !self.deaf())
    }

    /// The field that is open.
    pub(crate) fn field(&self) -> Option<Field<'_>> {
        let input = self.node(self.open()?).input.as_ref()?;
        let (rect, caret) = self.typing.unwrap_or_default();
        Some(Field { input, rect, caret })
    }

    /// Committed text for the open field. `false` when none is open or nobody took it.
    pub(crate) fn text(&self, typed: &str, fire: Fire) -> bool {
        self.typed(Event::Text(Zeroizing::new(typed.into())), fire)
    }

    /// A key of a keyboard, for the open field. What it leaves goes on as a direction or a verb.
    pub(crate) fn key(&self, key: Key, fire: Fire) -> bool {
        self.typed(Event::Key(key), fire)
    }

    /// An input method's text in progress for the open field, in place of the last. A secret never
    /// hears of one: it would show.
    pub(crate) fn preedit(&self, text: &str, fire: Fire) -> bool {
        let secret = self.field().is_some_and(|f| f.input.text.is_none());
        !secret && self.typed(Event::Preedit(text.into()), fire)
    }

    pub(super) fn typed(&self, ev: Event, fire: Fire) -> bool {
        self.climb(self.open(), ev, fire)
    }
}
