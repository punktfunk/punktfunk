//! Immediate-mode focus widgets: the settings menu list, the section tab strip,
//! the controller keyboard, and the scroll of a read-only page. And the primitives every
//! screen draws: the pill and the tag, the switch.
//!
//! The widget owns cursor, springs, and scroll. The screen owns row content and
//! what an activation means; every frame it hands the widget a fresh `RowSpec`
//! slice.

pub(crate) mod avatar;
pub(crate) mod cover;
mod flick;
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

pub use flick::*;
pub use keyboard::*;
pub use list::*;
pub use pill::*;
pub use switch::*;
pub use tabs::*;

pub use crate::view::kit::KeyMsg;
