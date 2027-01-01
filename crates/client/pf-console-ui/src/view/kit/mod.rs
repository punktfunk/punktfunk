//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

mod aloft;
mod bar;
mod button;
mod card;
mod cards;
mod choices;
mod collection;
mod cover;
mod coverflow;
mod explainer;
mod face;
mod facts;
mod field;
mod grid;
mod heading;
mod key_tray;
mod keyboard;
mod legend;
mod list;
mod looks;
mod notice;
mod pad_art;
mod pad_column;
mod page;
mod pill;
mod prose;
mod room;
mod row;
mod rows;
mod says;
mod search;
mod sections;
mod sheet;
mod shelf;
mod small;
mod statement;
mod status;
mod swatch;
#[cfg_attr(not(test), allow(dead_code))] // Only the gallery draws it.
mod switch;
mod tabs;
#[cfg_attr(not(test), allow(dead_code))] // Only the gallery draws it.
mod tag;
#[cfg(test)]
pub(crate) mod tests;
mod tile;
mod typing;

pub(crate) use button::Button;
pub(crate) use cards::RowCards;
pub(crate) use choices::Choices;
#[cfg(test)]
pub(crate) use collection::COLLECTION;
pub(crate) use collection::{tiles_across, CollectionTile};
pub(crate) use key_tray::{named, KeyTray, Named};
pub(crate) use keyboard::{keys_h, Keyboard};
pub use keyboard::{Chord, ChordKey, KeyMsg, Keyed};
pub(crate) use list::List;
pub(crate) use looks::{Looks, Scene};
pub(crate) use notice::Notice;
pub(crate) use pill::{Lead, Pill, Trail};
pub(crate) use prose::{Passage, Prose};
pub(crate) use sheet::{Picker, Sheet};
pub(crate) use small::{SmallRow, SmallRows, Thumb};
pub(crate) use status::Status;
pub(crate) use tabs::Tabs;
pub(crate) use typing::{Typed, Typing};
pub(crate) use {
    card::Card,
    explainer::Explainer,
    facts::{Facts, Pairs},
    field::Field,
    heading::Heading,
    rows::{broken, Divider, End, Row, SheetRow},
    search::Search,
    sections::{Sections, HANG},
    sheet::{Menu, Place},
    statement::{Statement, Words},
    tile::{Tile, TileWords},
};

pub(crate) use cover::{opened_size, Cover, Title};
pub(crate) use coverflow::Coverflow;
pub(crate) use face::Face;
pub(crate) use grid::{arrives, Grid, Letters};
pub(crate) use pad_art::PadArt;
pub(crate) use pad_column::{
    ColumnNotes, ColumnSays, ColumnWaits, PadColumn, PadName, PadRow, SideHead,
};
pub(crate) use room::{room_size, Room};
pub(crate) use says::{Act, IconMark, SaysPage};
pub(crate) use shelf::{cover_height, on_shelf, Shelf};
pub(crate) use swatch::{light, Swatch};
pub(crate) use {
    bar::{Bar, Mark, OnHost, Pads, Person, TitleLine},
    explainer::ExplainerProps,
    legend::{legend_middle, legend_top, Legend},
    page::{
        filters_high, logo_size, page_edge, AtFoot, Blocks, BrowsePage, ColumnsPage, Index,
        Leading, ListPage, PicturePage, Query, SectionsPage, StatementPage, TypingPage,
    },
    sheet::TileSpec,
};
// What only the tests and the gallery name.
#[cfg(test)]
pub(crate) use {
    bar::Chip, facts::FactsProps, notice::NoticeProps, pad_art::PadArtProps, page::Root,
    pill::PillProps, switch::Switch, tag::Tag,
};
