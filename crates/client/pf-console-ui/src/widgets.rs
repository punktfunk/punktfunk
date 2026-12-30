//! What the console's screens are made of, as painters: a list's row, the pill and the tag, the
//! switch, the keyboard's keys, a sheet, a notice, a cover.
//!
//! Each is data with functions that measure it and draw it, and keeps nothing from one frame to the
//! next. The components in `view/kit/` place them and take what a person does.

pub(crate) mod avatar;
pub(crate) mod cover;
#[cfg_attr(not(test), allow(dead_code))] // No screen draws one yet.
pub(crate) mod framed;
pub mod heading;
mod keyboard;
mod list;
pub mod notice;
pub(crate) mod pad;
pub(crate) mod picker;
mod pill;
pub mod sheet;
mod switch;
mod tabs;

pub use keyboard::*;
pub use list::*;
pub use pill::*;
pub use switch::*;
pub use tabs::*;

pub use crate::view::kit::{KeyMsg, Keyed as Keyboard};
