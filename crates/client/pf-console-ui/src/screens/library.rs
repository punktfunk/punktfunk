//! One host's titles: the Games tab's rows over a grid or a coverflow shelf.
//!
//! One screen on the shell stack. B pops; A launches the focused title in this window.
//! The shell owns aurora, chrome and the connecting overlay. Every line lives in one
//! scroll and one focus tree ([`games`]): the sort/view pills ([`bar`]), the host pill,
//! the section rows, and the field, which is the grid or the shelf by `library_view`.
//! A collection's shelf has only the pills and its field.
//!
//! `host.pin` is load-bearing: a pinned card launches with that preset. Posters decode in
//! [`art`], so every screen keeps one cache size.
//! Entrance waits for neighbourhood art or 400 ms. Pin with this screen's tests.

use crate::anim::{entrances, Entrance, EntranceAt, Spring};
use crate::anim::{
    BUMP_C, BUMP_K, BUMP_V, ENTER_RISE, ENTER_SCALE, ENTER_TURN_DEG, SPRING_C, SPRING_K,
};
use crate::coverflow::{
    project, shelf_matrix, POSTER_H, RECEDE_FADE, RECEDE_SCALE, ROTATE_DEG, SHELF_CORNER,
    SHELF_COVER_MIN, SHELF_EYE, SHELF_SPACING,
};
use crate::el::{Axis, El, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::grid::{
    grid_col_hint, grid_step, step_cursor, GridDir, GridShape, StepResult, GRID_GAP, GRID_H,
    GRID_W, JUMP,
};
use crate::library::{store_label, LibraryGame, LibraryPhase, LibraryShared, LibraryView, Stale};
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::{ConnectIntent, Ctx, Outbox, ScreenView};
use crate::theme::{art_sampling, fill, stroke, Fonts, Frame, W};
use crate::widgets::{button, button_w, BUTTON_H};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, Image, RRect, Rect, M44};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) mod art;
pub(crate) mod bar;
mod card;
mod games;
use art::{
    art_to_evict, draw_poster_placeholder, share_cover, shared_cover, ArtBudget, ArtDecoder,
};
pub(crate) use games::CustomizeScreen;
use games::{Band, Line, Zone};

/// The screen's scroll node, title `i`'s grid cell, the shelf strip and its cover `i`.
const GRID: &str = "library-grid";
fn grid_cell(i: usize) -> Id {
    Id::new("library-cell", i)
}
fn shelf_strip() -> Id {
    Id::new("library-shelf", 0)
}
fn shelf_cover(i: usize) -> Id {
    Id::new("library-cover", i)
}
/// The first node of line `i` in the scroll; one past the last line is the foot's pad.
fn line_id(i: usize) -> Id {
    Id::new("library-line", i)
}
/// The grid's rows from `row` on, as one virtual list.
fn rows_id(row: usize) -> Id {
    Id::new("library-rows", row)
}
/// Air between grid rows: a card's text and the plate's outset.
const ROW_GAP: f64 = 22.0;
/// A heading over the grid: its line and the air to row 0.
const GRID_HEADING: f64 = 34.0;
/// Row 0's air under the Hosts row with no heading over it: the plate's outset and a breath.
const EMBED_AIR: f64 = 14.0;
/// New covers a screen adopts a frame. Each is a texture upload on its first draw, and a
/// shelf's worth landing together stalls the GPU for a frame.
const ADOPT_PER_FRAME: usize = 4;
/// A grid row down counts as this many entrance steps, 120 ms at [`entrances::GRID`], so
/// rows follow one another instead of each rippling at once.
const ROW_STEPS: usize = 3;
/// Room for the plate's outset past the first column.
const PLATE_AIR: f64 = 32.0;
/// Air under the sort/view row before the next line.
const BAR_AIR: f64 = 4.0;
/// The shelf's group heading, and the vertical air round its covers.
const SHELF_HEAD: f64 = 26.0;
const SHELF_AIR: f64 = 44.0;
/// The state card's height among the tab's rows.
const STATE_H: f64 = 190.0;
/// Air a scroll keeps round the focused item, design units.
const REVEAL_AIR: f64 = 20.0;
/// Spinner for list-in-flight and the 400 ms art wait; nothing draws until entrance frame 1.
fn draw_loading(canvas: &Canvas, ui: &Frame, rect: Rect, k: f64, fonts: &Fonts, t: f64) {
    let w = f64::from(rect.width());
    let cx = f64::from(rect.left) + w / 2.0;
    let cy = f64::from(rect.top) + f64::from(rect.height()) / 2.0;
    // Same arc as `shell::overlays::draw_takeover`. A frozen arc under reduced motion reads hung.
    fonts.centered(
        canvas,
        pf_l10n::client::lib_loading(),
        W::Regular,
        14.0 * k,
        ui.fg(0.55),
        cx,
        cy + 26.0 * k,
        w * 0.8,
    );
    crate::theme::spinner(canvas, ui, cx, cy - 26.0 * k, 22.0 * k, t);
}

/// The state card's button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum StateAction {
    Retry,
    StreamDesktop,
}

impl StateAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            StateAction::Retry => pf_l10n::common::common_retry(),
            StateAction::StreamDesktop => pf_l10n::client::lib_stream_desktop(),
        }
    }
}

/// Write `library_sort` only. Screens re-read it each frame; assigning the field reverts.
pub(super) fn store_sort(sort: crate::collate::SortKey, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_sort = sort.id().to_string();
        true
    });
}

/// Write `library_view`. Settings and this bar share the key; last write wins next frame.
fn store_view(view: LibraryView, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_view = view.id().to_string();
        true
    });
}

pub(crate) struct LibraryScreen {
    /// Whole row: a collection's shelf is built from it. `pin` is the one-off preset.
    host: HostRow,
    shared: Option<LibraryShared>,
    // Snapshot of the shared model; re-pulled when `generation` bumps.
    generation: u64,
    /// The model's `order` the view was sorted at: a bump without it keeps the view.
    order: u64,
    phase: LibraryPhase,
    games: Arc<Vec<LibraryGame>>,
    /// Disk-cache titles, not an error: a sleeping host still has a working library.
    stale: Stale,
    /// Display order into `games`. Cursor indexes this; art keys on model ids, not positions.
    view: Vec<usize>,
    sort: crate::collate::SortKey,
    /// One collated group. Index-level, so the art pump never learns a filter exists.
    filter: Option<crate::collate::GroupKey>,
    /// Held, not re-derived: `Store("Steam")` and `Platform("Steam")` both read "Steam".
    filter_label: Option<String>,
    /// A title search as typed: titles containing it stay, both folded by
    /// [`punktfunk_core::search::fold`].
    query: Option<String>,
    /// A collection's or a search's shelf: the pills and the field, no rows.
    drilled: bool,
    /// The Collections row's tiles, collated with the view.
    collections: Vec<super::collections::Collection>,
    // Integer cursor is the authority; the eased position chases it.
    cursor: i32,
    /// Last drawn card rects (axis-aligned; tilt is inside finger slop). Empty if culled.
    geom: Vec<Rect>,
    anim: Spring,
    bump: Spring,
    view_mode: LibraryView,
    /// The sort/view pills' sliding capsules. Boxed: `Screen` moves by value and this
    /// variant is among its larger ones.
    bar: Box<bar::Bar>,
    /// Seat scroll and capsules next frame: a new arrangement does not glide from the old.
    snap_scroll: bool,
    /// The grid's layout, scroll and hit rects. A cell: the card painters borrow the
    /// screen while the tree lays them out. Boxed, as `bar` is.
    grid: RefCell<Box<Tree>>,
    /// The grid scroll keeps the focus row in view. A finger pan lets go until focus moves.
    follow: bool,
    /// Columns the last grid frame drew. `None` until then — do not invent a count.
    grid_cols_last: Option<usize>,
    /// Last chosen column, carried across vertical moves ([`grid_col_hint`]).
    grid_col: usize,
    /// Recoil axis. A vertical refuse must not nudge the field sideways.
    bump_vertical: bool,
    /// Decoded rasters at draw size, mips baked ([`decode_poster`]). Not deferred encoded.
    art: HashMap<String, Image>,
    /// Posters Skia could not decode; asked once, not every frame.
    art_failed: std::collections::HashSet<String>,
    /// Covers this screen has only the bytes of, decoding off the render thread.
    decoder: ArtDecoder,
    /// Covers decoded and waiting to join `art`, [`ADOPT_PER_FRAME`] at a time.
    arriving: std::collections::VecDeque<(String, Image)>,
    /// Decode scale: `draw` sets it from `k` each frame. A cover keeps the scale it was
    /// decoded at.
    art_k: f64,
    /// This device's, from the last render.
    art_budget: ArtBudget,
    /// Last-draw frame per id: eviction drops the longest unseen first, and a cover never
    /// drawn (stamp 0) before any other.
    art_seen: HashMap<String, u64>,
    /// The `games` indices each `art_seen` stamp of the last three frames named, in slot
    /// `frame % 3`, so [`Self::art_wanted`] reads the titles on screen without a lookup per
    /// title. Holds only stamps from `stamps_from` on: a list in a new order restarts it.
    stamps: [(u64, Vec<usize>); 3],
    stamps_from: u64,
    /// Each title's first place in `view`; `u32::MAX` for a title the view leaves out.
    view_at: Vec<u32>,
    frame: u64,
    /// Armed after neighbourhood art or 400 ms. Unarmed, nothing draws.
    entrance: Option<Entrance>,
    entrance_armed: bool,
    /// Fan origin. [`Entrance`] wants item distance; the grid measures cells.
    entrance_anchor: usize,
    ready_at: Option<f64>,
    /// `library_sections`, re-read each frame.
    sections: Vec<(crate::library::Section, bool)>,
    /// Where the D-pad is ([`games`]); the field's own cursor is `cursor`.
    zone: Zone,
    /// The zone is the player's or the ready list's, not the arrival guess.
    seated: bool,
    /// A band zone's band, section and line as last placed: a band that empties hands focus
    /// to the line that takes its place.
    band_seat: Option<(usize, crate::library::Section, usize)>,
    /// Pills, chips, band items and the state button as last drawn, for the pointer and
    /// the line handoff.
    hits: Vec<(Zone, Rect)>,
    /// Under the Hosts row on the combined home: the plain grid, no pills.
    embedded: bool,
    /// Embedded, with the row holding focus: no focused card, no title line.
    quiet: bool,
    /// [`LibraryShared`]'s in-place edits as last synced: a title hidden or shown is no new list.
    edits: u64,
    /// The host whose list the screen holds. Another host's list is a new one; the same
    /// host's, refreshed, keeps the place.
    list_host: Option<String>,
    /// What a profile hides, in place of the host's list ([`Self::hidden`]).
    hidden: Option<Box<Hidden>>,
}

/// The titles hidden from a profile, as their own shelf: whose, by id and by name, and the
/// titles asked back whose answer is still out.
struct Hidden {
    profile: String,
    name: String,
    asked: Vec<String>,
}

/// A hidden card's ink, and the focused one's: there to bring back, not to play.
const HIDDEN_ALPHA: f32 = 0.45;
const HIDDEN_FOCUS_ALPHA: f32 = 0.8;

impl LibraryScreen {
    pub(crate) fn new(host: &HostRow) -> LibraryScreen {
        LibraryScreen {
            host: host.clone(),
            shared: None, // first render adopts from Ctx; the shell owns the handle
            generation: u64::MAX,
            order: u64::MAX,
            phase: LibraryPhase::Loading,
            games: Arc::default(),
            stale: Stale::No,
            view: Vec::new(),
            sort: crate::collate::SortKey::default(),
            filter: None,
            filter_label: None,
            query: None,
            drilled: false,
            collections: Vec::new(),
            cursor: 0,
            geom: Vec::new(),
            anim: Spring::rest(0.0),
            bump: Spring::rest(0.0),
            view_mode: LibraryView::default(),
            bar: Box::default(),
            snap_scroll: true,
            grid: RefCell::new(Box::new(Tree::new())),
            follow: true,
            grid_cols_last: None,
            grid_col: 0,
            bump_vertical: false,
            art: HashMap::new(),
            art_failed: std::collections::HashSet::new(),
            decoder: ArtDecoder::default(),
            arriving: std::collections::VecDeque::new(),
            // Design scale until the first `draw` sets `k`.
            art_k: 1.0,
            art_budget: ArtBudget::DESKTOP,
            art_seen: HashMap::new(),
            stamps: Default::default(),
            stamps_from: 0,
            view_at: Vec::new(),
            frame: 0,
            entrance: None,
            entrance_armed: false,
            entrance_anchor: 0,
            ready_at: None,
            sections: crate::library::sections(""),
            zone: Zone::Grid,
            seated: false,
            band_seat: None,
            hits: Vec::new(),
            embedded: false,
            quiet: false,
            edits: 0,
            list_host: None,
            hidden: None,
        }
    }

    /// What profile `profile`, called `name`, hides on `host`: the field alone, its cards
    /// dimmed, OK showing one again. Lists what [`Self::set_hidden_list`] hands it.
    pub(crate) fn hidden(host: &HostRow, profile: &str, name: &str) -> LibraryScreen {
        LibraryScreen {
            drilled: true,
            filter_label: Some(pf_l10n::client::lib_hidden_for(name)),
            hidden: Some(Box::new(Hidden {
                profile: profile.into(),
                name: name.into(),
                asked: Vec::new(),
            })),
            ..LibraryScreen::new(host)
        }
    }

    /// The command that fills a hidden shelf, or asks again.
    pub(crate) fn fetch_hidden(&self) -> Option<ConsoleCmd> {
        let h = self.hidden.as_ref()?;
        Some(ConsoleCmd::FetchHidden {
            addr: self.host.addr.clone(),
            mgmt: self.host.mgmt_port,
            fp_hex: self.host.fp_hex.clone(),
            profile: h.profile.clone(),
        })
    }

    /// The profile a hidden shelf lists for; `None` on any other.
    pub(crate) fn hidden_profile(&self) -> Option<&str> {
        self.hidden.as_ref().map(|h| h.profile.as_str())
    }

    /// The host's answer for a hidden shelf.
    pub(crate) fn set_hidden_list(&mut self, answer: crate::model::HiddenAnswer) {
        self.phase = match answer {
            crate::model::HiddenAnswer::Listed(games) => {
                self.games = Arc::new(games);
                self.restamp();
                match self.games.is_empty() {
                    true => LibraryPhase::Empty,
                    false => LibraryPhase::Ready,
                }
            }
            crate::model::HiddenAnswer::Failed(why) => LibraryPhase::Error {
                title: pf_l10n::client::lib_load_failed().into(),
                body: why,
                can_retry: true,
            },
        };
        self.cursor = 0;
        self.entrance = None;
        self.entrance_armed = false;
        self.ready_at = None;
        self.recollate();
    }

    /// Title `id` is back on its profile's shelf: it leaves this hidden one, and focus takes
    /// the title that slides into its place. The title it was.
    pub(crate) fn drop_hidden(&mut self, id: &str) -> Option<LibraryGame> {
        let h = self.hidden.as_mut()?;
        h.asked.retain(|a| a != id);
        let at = self.games.iter().position(|g| g.id == id)?;
        let gone = Arc::make_mut(&mut self.games).remove(at);
        self.restamp();
        if self.games.is_empty() {
            self.phase = LibraryPhase::Empty;
        }
        self.recollate();
        Some(gone)
    }

    /// A hidden title the host kept hidden: OK may ask again.
    pub(crate) fn keep_hidden(&mut self, id: &str) {
        if let Some(h) = self.hidden.as_mut() {
            h.asked.retain(|a| a != id);
        }
    }

    /// The focused host's shelf under the Hosts row.
    pub(crate) fn embedded(host: &HostRow) -> LibraryScreen {
        LibraryScreen {
            embedded: true,
            quiet: true,
            ..LibraryScreen::new(host)
        }
    }

    /// The row has focus (`true`) or has handed it down. A quiet shelf rests on its top
    /// row, where the pad leaves it: a pointer can leave from any row.
    pub(crate) fn set_quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
        if let Some(shape) = self.grid_shape().filter(|_| quiet) {
            self.cursor = self.grid_col.min(shape.row_len(0).saturating_sub(1)) as i32;
            self.follow = true;
        }
    }

    /// Titles to walk: Down from the row has somewhere to land.
    pub(crate) fn has_titles(&self) -> bool {
        matches!(self.phase, LibraryPhase::Ready) && self.len() > 0
    }

    /// The cursor is on the grid's top row, where Up leaves an embedded shelf.
    pub(crate) fn at_top(&self) -> bool {
        self.grid_shape()
            .is_none_or(|s| s.cell_of(self.cursor.max(0) as usize).0 == 0)
    }

    /// A finger has pulled the grid down past its top.
    pub(crate) fn pulled_past_top(&self) -> bool {
        self.grid.borrow().offset(Id::new(GRID, 0)) < 0.0
    }

    /// Arm once neighbourhood posters exist, or after 400 ms (art-less libraries still enter).
    fn arm_entrance(&mut self, t: f64, reduced: bool) {
        if self.entrance_armed || !matches!(self.phase, LibraryPhase::Ready) {
            return;
        }
        let since = *self.ready_at.get_or_insert(t);
        let cursor = self.cursor.max(0) as usize;
        let lo = cursor.saturating_sub(2);
        let hi = (cursor + 3).min(self.len());
        let have_art = (lo..hi)
            .filter_map(|i| self.game(i))
            .any(|g| self.art.contains_key(&g.id));
        // Empty filter: no art is coming; do not hold the spinner for the 400 ms deadline.
        if have_art || self.len() == 0 || t - since >= 0.4 {
            self.entrance_armed = true;
            self.entrance_anchor = cursor;
            let shelf = self.view_mode == LibraryView::Shelf && !self.embedded;
            let spec = if shelf {
                entrances::CARDS
            } else {
                entrances::GRID
            };
            self.entrance = Some(Entrance::new(spec, cursor, t, reduced));
        }
    }

    /// Fan sample `steps` from the anchor. Grid passes cell distance; a strip passes index.
    ///
    /// `None` is settled only after arming. Unarmed `None` has not begun: fade and travel stay 0.
    fn entrance_at(&self, steps: usize, t: f64) -> EntranceAt {
        match self.entrance {
            Some(e) => e.at(self.entrance_anchor + steps, t),
            None if self.entrance_armed => EntranceAt::SETTLED,
            None => EntranceAt {
                travel: 0.0,
                fade: 0.0,
            },
        }
    }

    /// Re-read sort, view and the host's live fields each frame: Settings and the host change
    /// while this screen is on the stack.
    fn adopt_settings(&mut self, ctx: &Ctx) {
        let sort = crate::collate::SortKey::parse(&ctx.settings.library_sort);
        if sort != self.sort {
            self.sort = sort;
            self.recollate();
        }
        let view = match self.embedded {
            true => LibraryView::Grid,
            false => LibraryView::parse(&ctx.settings.library_view),
        };
        let sections = crate::library::sections(&ctx.settings.library_sections);
        if view != self.view_mode || sections != self.sections {
            if view != self.view_mode {
                // A new arrangement lays the field out afresh: seat, do not glide from the old.
                self.snap_scroll = true;
            }
            self.view_mode = view;
            self.sections = sections;
            // Which titles a band holds out of the grid follows both.
            self.recollate();
        }
        // The row was cloned when the shelf opened; what the host has UP and the screens it
        // offers move under it. Only those: the rest is frozen on purpose (a pin the carousel
        // dropped must not retarget this shelf).
        if let Some(row) = ctx.hosts.iter().find(|h| h.key == self.host.key) {
            self.host.running.clone_from(&row.running);
            self.host.screens.clone_from(&row.screens);
        }
    }

    /// Columns that fit `rect` at `k`. Per-frame: a stale count puts cursor and layout on different grids.
    fn grid_cols(&self, ui: &Frame, rect: Rect, k: f64) -> usize {
        let avail = f64::from(rect.width()) - 2.0 * ui.edge(k);
        let pitch = (GRID_W + GRID_GAP) * k;
        // Last column has no trailing gap. As many as fit: the grid spans any width.
        (((avail + GRID_GAP * k) / pitch).floor() as i64).max(2) as usize
    }

    /// Last drawn grid. `None` until a frame: do not invent a column count.
    fn grid_shape(&self) -> Option<GridShape> {
        Some(GridShape::new(
            self.len(),
            self.grid_cols_last?,
            self.lead_count(),
        ))
    }

    /// Remember the cursor's column after a re-sort, press, or resize — not a chosen column.
    fn seat_grid_col(&mut self) {
        if let Some(shape) = self.grid_shape() {
            self.grid_col = shape.cell_of(self.cursor.max(0) as usize).1;
        }
    }

    /// Rebuild display order. Clamp the cursor; identity follow is [`Self::sync`]'s job. One
    /// sort: the Collections row groups the order the view was cut from.
    fn recollate(&mut self) {
        let sorted = crate::collate::filtered(&self.games[..], self.sort, self.filter.as_ref());
        let fold = punktfunk_core::search::fold;
        let query = self.query.as_deref().map(fold);
        self.view = (sorted.iter().copied())
            .filter(|&i| !self.banded(&self.games[i]))
            .filter(|&i| (query.as_deref()).is_none_or(|q| fold(&self.games[i].title).contains(q)))
            .collect();
        self.view_at.clear();
        self.view_at.resize(self.games.len(), u32::MAX);
        for (at, &g) in self.view.iter().enumerate().rev() {
            self.view_at[g] = at as u32;
        }
        self.cursor = self.cursor.clamp(0, (self.view.len() as i32 - 1).max(0));
        self.seat_grid_col();
        // Only an unfiltered shelf has the row, so `sorted` holds every title.
        let row = self.sectioned() && self.shows(crate::library::Section::Collections);
        self.collections = match row {
            true => super::collections::collections(&self.games, &sorted),
            false => Vec::new(),
        };
    }

    /// `None` if `i` is past the end or the order is stale.
    fn game(&self, i: usize) -> Option<&LibraryGame> {
        self.games.get(*self.view.get(i)?)
    }

    fn focused(&self) -> Option<&LibraryGame> {
        self.game(self.cursor.max(0) as usize)
    }

    /// Filtered tile count, not the full library.
    fn len(&self) -> usize {
        self.view.len()
    }

    // Narrow host readers for `RefreshRunning`. A `&HostRow` also hands over pin and preset.
    pub(crate) fn host_addr(&self) -> &str {
        &self.host.addr
    }

    pub(crate) fn host_mgmt_port(&self) -> u16 {
        self.host.mgmt_port
    }

    pub(crate) fn host_fp_hex(&self) -> &str {
        &self.host.fp_hex
    }

    pub(crate) fn host_key(&self) -> &str {
        &self.host.key
    }

    /// Whether this is `host`'s shelf: same row key, the same pin, if any, the same
    /// remembered profile, whose library the shelf is, and the same answer to whether it is
    /// this device's own host, which decides what a press on a title does.
    pub(crate) fn shelf_of(&self, host: &HostRow) -> bool {
        fn pin(h: &HostRow) -> Option<&str> {
            h.pin.as_ref().map(|p| p.id.as_str())
        }
        fn plays(h: &HostRow) -> Option<&str> {
            h.remembered().map(|p| p.id.as_str())
        }
        self.host.key == host.key
            && pin(&self.host) == pin(host)
            && plays(&self.host) == plays(host)
            && self.host.local == host.local
    }

    /// A decoded poster, for the launch hold drawn over this shelf. The focused tile
    /// keeps drawing underneath, so its poster is never the one evicted.
    pub(crate) fn poster(&self, id: &str) -> Option<&Image> {
        self.art.get(id)
    }

    /// The launch hold over this shelf draws `id`'s cover: decoded and kept like a tile in
    /// view, wherever its tile sits.
    pub(crate) fn keep_cover(&mut self, id: &str) {
        match self.art_seen.get_mut(id) {
            Some(frame) => *frame = self.frame,
            None => drop(self.art_seen.insert(id.to_string(), self.frame)),
        }
        if let Some(g) = self.games.iter().position(|g| g.id == id) {
            self.stamped(g);
        }
    }

    /// `games[g]` was stamped in `art_seen` this frame.
    fn stamped(&mut self, g: usize) {
        let slot = &mut self.stamps[(self.frame % 3) as usize];
        if slot.0 != self.frame {
            *slot = (self.frame, Vec::new());
        }
        slot.1.push(g);
    }

    /// `games` changed order: the stamps name other titles now.
    fn restamp(&mut self) {
        self.stamps = Default::default();
        self.stamps_from = self.frame.wrapping_add(1);
    }

    /// Where this title's tile was last drawn — what the launch hold flies its cover
    /// out of. Empty when the shelf has not drawn it (culled, or never laid out), which
    /// the hold reads as "no tile" and arrives in place instead.
    pub(crate) fn tile_rect(&self, id: &str) -> Rect {
        (0..self.geom.len())
            .find(|&i| self.game(i).is_some_and(|g| g.id == id))
            .map_or(Rect::new_empty(), |i| self.geom[i])
    }

    /// Filtered length for tests in another module, which cannot reach [`Self::len`].
    #[cfg(test)]
    pub(crate) fn len_for_test(&self) -> usize {
        self.len()
    }

    /// One collated group. Call before first render so the whole library never flashes.
    pub(crate) fn set_filter(&mut self, key: crate::collate::GroupKey, label: String) {
        self.filter = Some(key);
        self.filter_label = Some(label);
        self.drilled = true;
        self.recollate();
    }

    /// The titles whose name contains `query`, any case. Called before first render, as
    /// [`Self::set_filter`] is.
    pub(crate) fn set_query(&mut self, query: &str) {
        self.query = Some(query.into());
        self.filter_label = Some(pf_l10n::client::lib_query_quoted(query));
        self.drilled = true;
        self.recollate();
    }

    /// The whole library with no rows: drilled without a filter.
    #[cfg(test)]
    pub(crate) fn all_titles(&mut self) {
        self.drilled = true;
        self.recollate();
    }

    /// Take decoded posters from the screen that pushed this one. The model's queue is already drained.
    pub(crate) fn adopt_art(&mut self, art: HashMap<String, Image>) {
        self.art = art;
    }

    fn sync(&mut self, library: &LibraryShared) {
        if self.shared.is_none() {
            self.shared = Some(library.clone());
        }
        // `LibraryShared` is Arc; a borrow of `self.shared` forbids the `&mut self` recollate.
        let Some(shared) = self.shared.clone() else {
            return;
        };
        if self.hidden.is_none() && shared.generation() != self.generation {
            let snap = shared.snapshot();
            let (phase, mut games, generation) = (snap.phase, snap.games, snap.generation);
            // This device's own host has no desktop to stream.
            if self.host.local {
                Arc::make_mut(&mut games).retain(|g| g.id != crate::library::DESKTOP_ID);
            }
            // A title hidden or shown in place keeps the shelf: the cursor stays on its index.
            let edited = !self.games.is_empty() && snap.edits != self.edits;
            self.edits = snap.edits;
            // A list arrives afresh on an empty screen or from another host. The same host's,
            // cached then live or refreshed with titles added and gone, keeps the place.
            let fresh = !edited
                && (self.games.is_empty() || self.list_host.as_deref() != Some(&*snap.host));
            self.list_host = Some(snap.host);
            // Title under the cursor. Stack survives a stream; only a moving list can lose it.
            let anchor = (!fresh)
                .then(|| self.focused().map(|g| g.id.clone()))
                .flatten();
            self.stale = snap.stale;
            // Mount vs later list: an empty screen is "fresh" against every list.
            let was_empty = self.games.is_empty();
            self.phase = phase;
            self.games = games;
            self.generation = generation;
            // A running badge or a download's progress keeps every title where it is.
            let resort = fresh || edited || snap.order != self.order;
            self.order = snap.order;
            if fresh {
                self.cursor = 0;
                self.anim = Spring::rest(0.0);
                self.bump = Spring::rest(0.0);
                // First list inherits adopted art (the queue is already drained). A later list clears.
                if !was_empty {
                    self.art.clear();
                    self.art_seen.clear();
                    self.art_failed.clear();
                }
                self.entrance = None;
                self.entrance_armed = false;
                self.ready_at = None;
            }
            if resort {
                self.restamp();
                self.recollate();
                // After recollate: the filtered view may no longer contain the anchor.
                if let Some(id) = anchor {
                    if let Some(i) = self.view.iter().position(|&i| self.games[i].id == id) {
                        self.cursor = i as i32;
                        self.seat_grid_col();
                    }
                }
            }
        }
        let k = self.art_k;
        // Publish the size a host should decode at, so one that can decode off-thread produces
        // exactly what this screen would have cached.
        shared.set_art_scale(k);
        // Already-decoded posters cost a move; they queue with the decoder's for adoption.
        let decoded = shared.drain_decoded().into_iter();
        self.arriving
            .extend(decoded.map(|(id, poster)| (id, poster.into_image())));
        self.adopt_decoded();
        // What this screen lacks goes to its decoder, eight a frame and never past its queue.
        // The bytes stay in the model, so a cover another screen took, or one this screen
        // evicted, comes back here. Another screen's cover is a clone: no decode, no upload.
        let mut wanted = self.art_wanted();
        wanted.retain(|id| match shared_cover(&self.host.fp_hex, id, k) {
            Some(img) => {
                self.art.insert(id.clone(), img);
                false
            }
            None => true,
        });
        let ask = wanted.iter().filter(|id| !self.decoder.pending(id));
        let room = self.decoder.room().min(8);
        for (id, bytes) in shared.art_for(ask.map(String::as_str), room) {
            self.decoder.want(id, bytes, k);
        }
    }

    /// Covers the host or the decoder finished join `art` a few a frame, and one this screen
    /// holds stays: a new copy would only upload the same cover again. Undecodable ones are
    /// marked so they are asked once.
    fn adopt_decoded(&mut self) {
        for (id, img) in self.decoder.finished() {
            match img {
                Some(img) => self.arriving.push_back((id, img)),
                None => {
                    tracing::info!(%id, "undecodable poster");
                    self.art_failed.insert(id);
                }
            }
        }
        for _ in 0..ADOPT_PER_FRAME {
            let Some((id, img)) = self.arriving.pop_front() else {
                break;
            };
            share_cover(
                &self.host.fp_hex,
                &id,
                self.art_k,
                &img,
                self.art_budget.held,
            );
            self.art.entry(id).or_insert(img);
        }
    }

    /// Warm-up only: `art` for the titles, bare leading tiles and every third title, so the
    /// warm-up draws each placeholder beside covers. The entrance runs as on a first visit;
    /// both are programs the GPU would otherwise compile then.
    pub(crate) fn warm(&mut self, art: &Image) {
        for (i, g) in self.games.iter().enumerate() {
            if !g.leads() && i % 3 != 2 {
                self.art.insert(g.id.clone(), art.clone());
            }
        }
    }

    /// Titles to decode next: on screen last frame first, rows included, then the next
    /// [`ArtBudget::ahead`] places of the view from its first drawn title, so a scroll decodes
    /// ahead. A window of places, well under [`ArtBudget::held`]: counting only the covers still
    /// missing walks the whole library as they land, and eviction then chases the decoder.
    fn art_wanted(&self) -> Vec<String> {
        let recent = self.frame.saturating_sub(2);
        let seen = |id: &String| self.art_seen.get(id).is_some_and(|&f| f >= recent);
        let lacking = |id: &String| {
            !self.art.contains_key(id)
                && !self.art_failed.contains(id)
                && !self.arriving.iter().any(|(a, _)| a == id)
        };
        // The titles seen in the window, in catalog order: from the stamps when they cover
        // it, else from every title.
        let shown: Vec<usize> = if self.stamps_from <= recent {
            let mut shown: Vec<usize> = (self.stamps.iter())
                .filter(|(f, _)| *f >= recent)
                .flat_map(|(_, v)| v.iter().copied())
                .filter(|&g| self.games.get(g).is_some_and(|t| seen(&t.id)))
                .collect();
            shown.sort_unstable();
            shown.dedup();
            shown
        } else {
            (0..self.games.len())
                .filter(|&g| seen(&self.games[g].id))
                .collect()
        };
        let mut out: Vec<String> = (shown.iter().map(|&g| &self.games[g].id))
            .filter(|id| lacking(id))
            .cloned()
            .collect();
        let first_seen = (shown.iter())
            .filter_map(|&g| self.view_at.get(g).copied())
            .filter(|&at| at != u32::MAX)
            .min()
            .map(|at| at as usize);
        for &g in (self.view.iter())
            .skip(first_seen.unwrap_or(0))
            .take(self.art_budget.ahead)
        {
            let id = &self.games[g].id;
            if lacking(id) && !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }

    /// The grid's own D-pad: cells, rows and pages. Its edges belong to [`games`].
    fn grid_menu(&mut self, ev: MenuEvent, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Move(MenuDir::Left) => self.grid_move(GridDir::Left),
            MenuEvent::Move(MenuDir::Right) => self.grid_move(GridDir::Right),
            MenuEvent::Move(MenuDir::Up) => self.grid_move(GridDir::Up),
            MenuEvent::Move(MenuDir::Down) => self.grid_move(GridDir::Down),
            MenuEvent::JumpBack => self.grid_move(GridDir::PageBack),
            MenuEvent::JumpForward => self.grid_move(GridDir::PageForward),
            _ => self.ready_action(ev, fx),
        }
    }

    fn grid_move(&mut self, dir: GridDir) -> Option<MenuPulse> {
        self.follow = true;
        // Last drawn shape. Before the first grid frame there is nothing to guess from.
        let shape = self.grid_shape()?;
        match grid_step(self.cursor, shape, self.grid_col, dir) {
            StepResult::Moved(c) => {
                self.grid_col = grid_col_hint(shape, self.grid_col, dir, c);
                self.cursor = c;
                Some(MenuPulse::Move)
            }
            StepResult::Boundary => {
                // Against the push, on its axis. Zero recoil reads as a dropped input.
                let forward = matches!(dir, GridDir::Right | GridDir::Down | GridDir::PageForward);
                self.bump = Spring {
                    pos: self.bump.pos,
                    vel: -BUMP_V * if forward { 1.0 } else { -1.0 },
                };
                self.bump_vertical = !matches!(dir, GridDir::Left | GridDir::Right);
                Some(MenuPulse::Boundary)
            }
        }
    }

    /// The desktop tile's caption: the host's desk, or the game it already has up. Reads
    /// `HostRow::running`, as the Desktops tile does, so the two cannot disagree.
    pub(crate) fn desktop_caption(&self) -> String {
        if self.host.running.is_empty() {
            pf_l10n::client::lib_desktop().into()
        } else {
            pf_l10n::client::lib_resume_title(&self.host.running)
        }
    }

    /// This shelf's host itself, launching nothing — asking a host to launch what it is
    /// already showing is how a second copy starts.
    fn desktop_intent(&self) -> ConnectIntent {
        ConnectIntent::to_host(&self.host, None)
    }

    /// Launch `g` on this shelf's host ([`Self::launch_on`]).
    fn launch_intent(&self, g: &LibraryGame) -> ConnectIntent {
        Self::launch_on(&self.host, g)
    }

    /// Launch `g` on `host`, or resume it where its badge says it is up: launching a title
    /// that is up starts a second copy. This device's own host streams nothing, so there `g`
    /// is always started. OK on a poster and Play in its menu both read this.
    pub(crate) fn launch_on(host: &HostRow, g: &LibraryGame) -> ConnectIntent {
        let mut intent = ConnectIntent::to_host(host, Some((&g.id, &g.title)));
        if g.running && !host.local {
            intent.launch = None;
        }
        intent
    }

    /// A search that found nothing: the shelf says so instead of standing empty.
    pub(crate) fn no_match(&self) -> bool {
        self.query.is_some() && self.len() == 0 && matches!(self.phase, LibraryPhase::Ready)
    }

    /// The button the state card offers: Retry after a failure that can retry, the desk
    /// when the host has no titles and is not this device's own.
    fn state_action(&self) -> Option<StateAction> {
        match self.phase {
            LibraryPhase::Error {
                can_retry: true, ..
            } => Some(StateAction::Retry),
            LibraryPhase::Empty if self.hidden.is_none() && !self.host.local => {
                Some(StateAction::StreamDesktop)
            }
            _ => None,
        }
    }

    /// OK on the state card's button.
    fn state_confirm(&mut self, fx: &mut Outbox) -> Option<MenuPulse> {
        match self.state_action()? {
            StateAction::Retry => {
                self.phase = LibraryPhase::Loading; // optimistic; the fetch re-syncs
                let fetch = self.fetch_hidden();
                fx.cmds
                    .push(fetch.unwrap_or_else(|| ConsoleCmd::fetch_library(&self.host)));
            }
            StateAction::StreamDesktop => fx.connect = Some(self.desktop_intent()),
        }
        Some(MenuPulse::Confirm)
    }

    fn ready_action(&mut self, ev: MenuEvent, fx: &mut Outbox) -> Option<MenuPulse> {
        if !matches!(self.phase, LibraryPhase::Ready) {
            return None;
        }
        if self.hidden.is_some() {
            return self.hidden_action(ev, fx);
        }
        match ev {
            MenuEvent::Confirm => {
                let g = self.focused()?;
                // The desktop tile streams the host and launches nothing — asking a host
                // to launch what it is already showing is how a second copy starts.
                let desktop = g.id == crate::library::DESKTOP_ID;
                if desktop {
                    fx.connect = Some(self.desktop_intent());
                    return Some(MenuPulse::Confirm);
                }
                fx.connect = Some(self.launch_intent(g));
                Some(MenuPulse::Confirm)
            }
            // The poster's menu: Y on a pad, OK held on a remote.
            MenuEvent::Secondary => {
                let g = self.focused()?;
                // The desktop tile IS the host, so its menu is the host's.
                if g.id == crate::library::DESKTOP_ID {
                    fx.options(super::card_menu::CardMenu::for_host(&self.host));
                } else {
                    let cover = self.art.get(&g.id).cloned();
                    fx.options(super::card_menu::CardMenu::for_game(&self.host, g, cover));
                }
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop();
                None
            }
            MenuEvent::Tertiary
            | MenuEvent::Move(_)
            | MenuEvent::Sector(_)
            | MenuEvent::JumpBack
            | MenuEvent::JumpForward => None,
        }
    }

    /// A hidden shelf's pad: OK, or Y as the legend says, asks the host to show the focused
    /// title again, once until it answers; Back leaves.
    fn hidden_action(&mut self, ev: MenuEvent, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Confirm | MenuEvent::Secondary => {
                let g = self.focused()?.clone();
                let h = self.hidden.as_mut()?;
                if h.asked.contains(&g.id) {
                    return Some(MenuPulse::Boundary);
                }
                h.asked.push(g.id.clone());
                fx.cmds.push(ConsoleCmd::SetHidden {
                    addr: self.host.addr.clone(),
                    mgmt: self.host.mgmt_port,
                    fp_hex: self.host.fp_hex.clone(),
                    profile: h.profile.clone(),
                    name: h.name.clone(),
                    app_id: g.id,
                    title: g.title,
                    hidden: false,
                });
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop();
                None
            }
            _ => Some(MenuPulse::Boundary),
        }
    }

    /// The card under `p`, nearest the cursor first — shelf covers can overlap, and
    /// first-by-index would pick a buried one. Only inside the field's viewport, where a card
    /// is drawn. Geometry is a frame old, so a refresh that shortened the shelf cannot produce
    /// an index past its end.
    fn card_under(&self, p: Pointer) -> Option<usize> {
        let view = self.grid.borrow().visible(Id::new(GRID, 0));
        view.filter(|v| p.hits(*v))?;
        self.geom
            .iter()
            .enumerate()
            .filter(|(i, r)| *i < self.len() && p.hits(**r))
            .min_by_key(|(i, _)| (*i as i32 - self.cursor).abs())
            .map(|(i, _)| i)
    }

    fn step(&mut self, delta: i32, clamp: bool) -> Option<MenuPulse> {
        match step_cursor(self.cursor, self.len(), delta, clamp) {
            StepResult::Moved(to) => {
                self.cursor = to;
                Some(MenuPulse::Move)
            }
            StepResult::Boundary => {
                self.bump = Spring {
                    pos: self.bump.pos,
                    vel: -BUMP_V * f64::from(delta.signum()),
                };
                self.bump_vertical = false; // shelf is a line; recoil is horizontal
                Some(MenuPulse::Boundary)
            }
        }
    }

    /// Length of the leading band ([`LibraryGame::leads`]): the desktop tile and the
    /// launchers behind it. This is [`GridShape`]'s split, not a count of launchers.
    fn lead_count(&self) -> usize {
        self.view
            .iter()
            .map_while(|&i| self.games.get(i))
            .take_while(|g| g.leads())
            .count()
    }

    /// The shelf or grid without the focus claim: Home draws an embedded shelf through this,
    /// the Games tab through [`ScreenView::render`].
    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        // Published before the sync that reads it: the poster cache is sized against the
        // scale its covers will be drawn at, and a decode is not something this can redo.
        self.art_k = k;
        self.art_budget = ArtBudget::of(ctx.device);
        self.sync(ctx.library);
        self.adopt_settings(ctx);
        self.frame = self.frame.wrapping_add(1);
        self.anim
            .step(f64::from(self.cursor), SPRING_K, SPRING_C, dt);
        self.anim.settle(f64::from(self.cursor), 0.001, 0.01);
        self.bump.step(0.0, BUMP_K, BUMP_C, dt);
        self.bump.settle(0.0, 0.3, 4.0);
        // Twin in `home.rs`: haptic survives, travel does not.
        if ui.reduce_motion {
            self.bump = Spring::rest(0.0);
        }
        let ready = matches!(self.phase, LibraryPhase::Ready);
        if ready {
            self.arm_entrance(ctx.t, ctx.ui.reduce_motion);
            if self.entrance.is_some_and(|e| e.done(ctx.t)) {
                self.entrance = None;
            }
        }
        // A shelf with no rows around it shows the spinner until its first cards can enter;
        // the tab draws its rows meanwhile and the cards fade in under them.
        let waiting = !self.sectioned()
            && (matches!(self.phase, LibraryPhase::Loading) || (ready && !self.entrance_armed));
        if waiting {
            // Clear geom: `pointer` reads it a frame late.
            self.geom.clear();
            draw_loading(canvas, ui, rect, k, fonts, ctx.t);
            return;
        }
        self.draw_field(canvas, rect, k, dt, fonts, ctx);
        self.evict_art();
    }

    /// After draw: coldest = longest off screen, not longest since decode.
    fn evict_art(&mut self) {
        if self.art.len() <= self.art_budget.held {
            return;
        }
        let live: Vec<String> = self.art.keys().cloned().collect();
        for id in art_to_evict(&live, &self.art_seen, self.art_budget.held) {
            self.art.remove(&id);
            self.art_seen.remove(&id);
        }
    }

    /// A card's ink: whole, or dimmed on a hidden shelf, the focused one less.
    fn dim(&self, focused: bool) -> f32 {
        match (self.hidden.is_some(), focused) {
            (false, _) => 1.0,
            (true, false) => HIDDEN_ALPHA,
            (true, true) => HIDDEN_FOCUS_ALPHA,
        }
    }

    /// The focused-title band shows: on the tab and on a drilled shelf, not under Hosts.
    fn band_shown(&self) -> bool {
        !self.embedded && !self.quiet
    }

    /// The figure the sort gives `g` for its meta line, if it has one to give.
    fn sort_caption(&self, g: &LibraryGame) -> Option<String> {
        use crate::collate::SortKey;
        let s = g.stats.as_ref()?;
        match self.sort {
            SortKey::Recent if s.last_played_unix_ms > 0 => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                Some(crate::library::ago(
                    now.saturating_sub(s.last_played_unix_ms),
                ))
            }
            SortKey::PlayTime if s.play_time_ms >= 60_000 => {
                let min = s.play_time_ms / 60_000;
                Some(match min {
                    0..60 => pf_l10n::client::lib_played_minutes(min),
                    _ => pf_l10n::client::lib_played_hours(min / 60),
                })
            }
            _ => None,
        }
    }

    /// The screen's lines in one scroll: the pills, the chips and the bands, then the
    /// field — grid, shelf, or the card a failed or empty list leaves — and the title band
    /// over its foot.
    fn draw_field(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &Ctx,
    ) {
        let ui = ctx.ui;
        let t = ctx.t;
        let (bands, lines) = self.place_zone(ctx);
        let hidden = games::hides_for(ctx, &self.host)
            .map(|p| pf_l10n::client::lib_hidden_for(&p.display_name));
        let sectioned = self.sectioned();
        // The lines run on to the screen's foot and blur under the band there.
        let clip = canvas.local_clip_bounds().unwrap_or(rect);
        let foot = clip.bottom.max(rect.bottom);
        let g = self.field_geom(ui, rect, foot, k);
        let FieldGeom {
            shape,
            cw,
            ch,
            card_h,
            pitch_x,
            gap_y,
            grid_w,
            heading_h,
            split_row,
            shelf: geo,
            avail,
            view_h,
            pad,
            ..
        } = g;
        let snap = std::mem::take(&mut self.snap_scroll);
        self.follow |= snap;
        let land = snap || ui.reduce_motion;
        let applied = self.applied();
        self.bar.step(fonts, k, avail, true, applied, dt, land);
        // Where the scroll was headed before this frame's glide: the reveal starts from there.
        let grid = Id::new(GRID, 0);
        let aim = f64::from(self.grid.borrow().destination(grid));
        self.grid.get_mut().tick(dt as f32);

        // The recoil moves the drawing on its axis, never the cells a pointer hits.
        let bump = self.bump.pos * k;
        let (bump_x, bump_y) = if self.bump_vertical {
            (0.0, bump)
        } else {
            (bump, 0.0)
        };
        // Room left of the first column for the plate's outset; the padding gives it back.
        // With a band to treat them, the lines run on up under the chrome as well. A quiet
        // shelf clips at its top: the Hosts row is drawn there.
        let air = PLATE_AIR * k;
        let bleed = crate::blur::active();
        let top = if bleed && !(self.embedded && self.quiet) {
            clip.top.min(rect.top)
        } else {
            rect.top
        };
        let pad_top = rect.top - top;
        let viewport = Rect::from_xywh(
            rect.left - air as f32,
            top,
            rect.width() + air as f32,
            view_h as f32 + pad_top,
        );
        let (anchor_row, anchor_col) =
            shape.cell_of(self.entrance_anchor.min(self.len().saturating_sub(1)));
        let shelf_cards = geo.map(|g| self.shelf_cards(g, avail, k, t));
        let painted = RefCell::new(Vec::new());
        let hits = RefCell::new(Vec::new());
        let (painted, hits) = (&painted, &hits);
        let this = &*self;
        let pill_seen = |i: usize, r: Rect| hits.borrow_mut().push((Zone::Bar(i), r));
        let focus_pill = match this.zone {
            Zone::Bar(i) => Some(i),
            _ => None,
        };

        // A heading in its band, `down` of the band's height above its bottom.
        let heading = |label: &'static str, down: f64| {
            El::paint(move |canvas, band| {
                let (x, y) = (
                    f64::from(band.left) + bump_x,
                    f64::from(band.top) + down + bump_y,
                );
                card::heading(canvas, ui, fonts, label, x, y, k);
            })
        };
        let cell = move |i: usize, row: usize, col: usize| {
            El::paint(move |canvas, slot| {
                painted.borrow_mut().push(i);
                let Some(game) = this.game(i) else { return };
                let steps = ROW_STEPS * anchor_row.abs_diff(row) + anchor_col.abs_diff(col);
                let ent = this.entrance_at(steps, t);
                let focused = i == this.cursor.max(0) as usize && this.zone == Zone::Grid;
                let arrive = (ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel) as f32;
                let (cx, cy) = (slot.center_x(), slot.center_y());
                let rise = ((1.0 - ent.travel) * ENTER_RISE * k) as f32;
                canvas.save();
                canvas.translate((cx + bump_x as f32, cy + bump_y as f32 + rise));
                canvas.scale((arrive, arrive));
                canvas.translate((-cx, -cy));
                let art = this.art.get(&game.id);
                let desk = (game.id == crate::library::DESKTOP_ID).then(|| this.desktop_caption());
                let stat = this.sort_caption(game);
                let meta = card::meta(game, &this.host.name, stat.as_deref());
                let card = card::Card {
                    game,
                    art,
                    title: desk.as_deref().unwrap_or(&game.title),
                    meta: &meta,
                    focused: focused && !this.quiet,
                };
                let dim = this.dim(focused);
                card.paint(canvas, ui, fonts, slot, ch, k, ent.fade as f32 * dim);
                canvas.restore();
            })
            .id(grid_cell(i))
            .focusable((card::COVER_CORNER * k) as f32)
            .size(cw as f32, card_h as f32)
        };
        // Rows `from..to` of the grid, built only while in view.
        let rows = move |from: usize, to: usize| {
            El::virtual_list(
                Axis::Vertical,
                to - from,
                card_h as f32,
                gap_y as f32,
                move |r| {
                    let row = from + r;
                    let start = shape.row_start(row);
                    El::row()
                        .gap((pitch_x - cw) as f32)
                        .children((0..shape.row_len(row)).map(|col| cell(start + col, row, col)))
                },
            )
            .width(grid_w as f32)
            .id(rows_id(from))
        };
        let top = |label| heading(label, heading_h * 0.56).size(grid_w as f32, heading_h as f32);
        // The field's line: the shelf, or the grid's rows under their headings.
        let field = |id| match (geo, &shelf_cards) {
            (Some(g), Some(cards)) => vec![this.shelf_el(ui, g, cards, fonts, avail, k).id(id)],
            _ => {
                let mut els = match split_row {
                    Some(split) => vec![
                        top(pf_l10n::client::lib_section_launchers()).id(id),
                        rows(0, split),
                        heading(
                            pf_l10n::client::lib_section_games(),
                            gap_y + heading_h * 0.56,
                        )
                        .size(grid_w as f32, (gap_y + heading_h) as f32),
                        rows(split, shape.rows()),
                    ],
                    // Among the tab's rows, the grid is named like the rest.
                    None if sectioned => vec![
                        top(pf_l10n::client::lib_section_games()).id(id),
                        rows(0, shape.rows()),
                    ],
                    None => vec![
                        El::column().size(grid_w as f32, heading_h as f32).id(id),
                        rows(0, shape.rows()),
                    ],
                };
                els.push(El::column().size(grid_w as f32, gap_y as f32));
                els
            }
        };
        // Each line's first node carries its id: the reveal reads the lines off the layout.
        let build = || {
            let mut root = El::scroll(grid, Axis::Vertical).style(|s| {
                s.align_items = Some(taffy::AlignItems::START);
                s.padding.left = taffy::LengthPercentage::length((ui.edge(k) + air) as f32);
                s.padding.top = taffy::LengthPercentage::length(pad_top);
            });
            for (i, &line) in lines.iter().enumerate() {
                let id = line_id(i);
                root = match line {
                    Line::Bar => root
                        .child(
                            (this.bar)
                                .el(ui, fonts, k, avail, true, applied, focus_pill, &pill_seen)
                                .id(id),
                        )
                        .child(El::column().size(avail as f32, (BAR_AIR * k) as f32)),
                    Line::Chips => root.child(
                        this.chips_el(
                            ui,
                            ctx.hosts,
                            ctx.profiles,
                            hidden.clone(),
                            fonts,
                            avail,
                            k,
                            hits,
                        )
                        .id(id),
                    ),
                    Line::Band(b) => root.child(
                        this.band_el(ui, &bands[b], b, fonts, avail, (cw, ch), k, hits)
                            .id(id),
                    ),
                    Line::Grid => root.children(field(id)),
                    Line::State => root.child(
                        this.state_el(ui, fonts, avail, g.state_h, g.view_h - g.usable, k, t, hits)
                            .id(id),
                    ),
                };
            }
            let foot = El::column().size(avail as f32, pad as f32);
            root.child(foot.id(line_id(lines.len())))
        };
        let mut tree = this.grid.borrow_mut();
        let mut frame = tree.layout(build(), viewport);
        // A landing moved the scroll this frame: lay out again for the rows now in view.
        if this.follow_reveal(&mut tree, &frame, &lines, &g, aim, land) {
            frame = tree.layout(build(), viewport);
        }
        // The chips line and each band keep their focused item in view, centred; the
        // screen's scroll keeps the line.
        let sideways = match this.zone {
            Zone::Chip(i) => Some((games::chips_id(), games::chip_id(i))),
            Zone::Band { band, item } => {
                Some((games::band_id(band), games::band_item_id(band, item)))
            }
            _ => None,
        };
        if let Some((line, item)) = sideways {
            if let (Some(r), Some((view, max))) = (frame.rect(item), frame.scroll(line)) {
                let want = (r.center_x() - view.center_x()).clamp(0.0, max);
                tree.follow(line, want, land);
            }
        }
        let field = match geo {
            Some(_) => shelf_cover(this.cursor.max(0) as usize),
            None => grid_cell(this.cursor.max(0) as usize),
        };
        tree.set_focus((!this.quiet).then(|| games::zone_id(this.zone, field)));
        if bleed {
            tree.paint_focus(canvas, ui, frame, k as f32, dt);
        } else {
            let scrolled = (tree.offset(grid), frame.scroll(grid).map_or(0.0, |s| s.1));
            crate::widgets::soft_scroll(canvas, ui, viewport, viewport, scrolled, k, || {
                tree.paint_focus(canvas, ui, frame, k as f32, dt);
            });
        }
        drop(tree);

        self.record_frame(painted.take(), shelf_cards.as_deref(), hits.take(), &bands);
    }

    /// This frame's field metrics in `rect`, the lines running on to `foot`: the sizes the
    /// tree is built from. Navigation reads last-drawn columns, so a resize re-seats the
    /// cursor's column.
    fn field_geom(&mut self, ui: &Frame, rect: Rect, foot: f32, k: f64) -> FieldGeom {
        let shelf = self.view_mode == LibraryView::Shelf && !self.embedded;
        let avail = f64::from(rect.width()) - 2.0 * ui.edge(k);
        let tray = if self.band_shown() {
            crate::widgets::FOOT_TITLE_H * k
        } else {
            0.0
        };
        let band_top = f64::from(rect.bottom) - tray;
        let usable = band_top - f64::from(rect.top);
        let cols = self.grid_cols(ui, rect, k);
        if self.grid_cols_last != Some(cols) {
            self.grid_cols_last = Some(cols);
            self.seat_grid_col();
        }
        let shape = GridShape::new(self.len(), cols, self.lead_count());
        // Two-column clamp can overflow a narrow rect; shrink cells only, never headings.
        let fit = (avail / ((cols as f64 * (GRID_W + GRID_GAP) - GRID_GAP) * k)).clamp(0.25, 1.0);
        let (cw, ch) = (GRID_W * k * fit, GRID_H * k * fit);
        let pitch_x = cw + GRID_GAP * k * fit;
        // Under the Hosts row a heading (the launchers' band) takes the whole band too.
        let heading_h = if self.embedded && shape.split == 0 {
            EMBED_AIR
        } else {
            GRID_HEADING
        } * k;
        FieldGeom {
            shape,
            cw,
            ch,
            card_h: ch + card::text_h() * k,
            pitch_x,
            gap_y: ROW_GAP * k,
            grid_w: cols as f64 * pitch_x - GRID_GAP * k * fit,
            heading_h,
            split_row: (shape.split > 0).then(|| shape.split_row()),
            shelf: shelf.then(|| self.shelf_geo(usable, avail, k)),
            avail,
            usable,
            view_h: f64::from(foot - rect.top),
            // Matching bottom inset: the last row clears the band.
            pad: heading_h + (f64::from(foot) - band_top),
            state_h: if self.sectioned() {
                STATE_H * k
            } else {
                usable
            },
            breath: REVEAL_AIR * k,
        }
    }

    /// While the list follows focus, take the field's scroll from `aim`, where it was headed
    /// ([`Tree::destination`]), to the reveal of the focused item as `frame` laid it out. A
    /// target the scroll already reaches is kept, so a landed scroll rests. The tree glides
    /// there and parks under a finger ([`Tree::follow`]); a pan lets go until a move asks
    /// again. True when the scroll landed elsewhere this frame.
    #[allow(clippy::too_many_arguments)]
    fn follow_reveal(
        &self,
        tree: &mut Tree,
        frame: &crate::el::Frame<'_>,
        lines: &[Line],
        g: &FieldGeom,
        aim: f64,
        land: bool,
    ) -> bool {
        if !self.follow {
            return false;
        }
        let grid = Id::new(GRID, 0);
        let laid = tree.offset(grid);
        let (top, h) = self.focus_span(frame, lines, g);
        let max = frame.scroll(grid).map_or(0.0, |s| f64::from(s.1));
        let want = reveal(aim, top, h, g.usable, g.breath).clamp(0.0, max);
        tree.follow(grid, want as f32, land);
        tree.offset(grid) != laid
    }

    /// The focused item's `(top, height)` in the scroll's content, as `frame` laid it out:
    /// a grid row (its heading too on row 0), else its whole line, up to the next line's
    /// first node. A row not built yet sits where its virtual list puts it. An item on no
    /// line is at the top.
    fn focus_span(
        &self,
        frame: &crate::el::Frame<'_>,
        lines: &[Line],
        g: &FieldGeom,
    ) -> (f64, f64) {
        let top = |id| frame.rect(id).map(|r| f64::from(r.top));
        let Some(i) = lines.iter().position(|&l| l == games::line_of(self.zone)) else {
            return (0.0, 0.0);
        };
        let (Some(origin), Some(line), Some(next)) =
            (top(line_id(0)), top(line_id(i)), top(line_id(i + 1)))
        else {
            return (0.0, 0.0);
        };
        if self.zone == Zone::Grid && g.shelf.is_none() {
            let (row, _) = g.shape.cell_of(self.cursor.max(0) as usize);
            let from = g.split_row.filter(|s| row >= *s).unwrap_or(0);
            if let Some(rows) = top(rows_id(from)) {
                let row_top = rows + (row - from) as f64 * (g.card_h + g.gap_y);
                return match row {
                    0 => (line - origin, row_top + g.card_h - line),
                    _ => (row_top - origin, g.card_h),
                };
            }
        }
        (line - origin, next - line)
    }

    /// The plate's rect and the focused item's, as last painted, for a test to compare.
    #[cfg(test)]
    pub(crate) fn plate_vs_focus(&self) -> Option<(Rect, Rect)> {
        let tree = self.grid.borrow();
        let (plate, _) = tree.plate_rect()?;
        let field = grid_cell(self.cursor.max(0) as usize);
        let item = tree.rect(games::zone_id(self.zone, field))?;
        Some((plate, item))
    }

    /// Hit rects are the cells as laid out; covers drawn this frame stay warm.
    fn record_frame(
        &mut self,
        painted: Vec<usize>,
        shelf_cards: Option<&[ShelfCard]>,
        hits: Vec<(Zone, Rect)>,
        bands: &[Band],
    ) {
        self.geom.clear();
        self.geom.resize(self.len(), Rect::new_empty());
        let tree = self.grid.get_mut();
        for &i in &painted {
            self.geom[i] = tree.rect(grid_cell(i)).unwrap_or_else(Rect::new_empty);
        }
        if let (Some(cards), Some(strip)) = (shelf_cards, tree.rect(shelf_strip())) {
            for c in cards {
                self.geom[c.i] = c.bounds.with_offset((strip.left, strip.top));
            }
        }
        let mut seen: Vec<usize> = painted
            .into_iter()
            .chain(shelf_cards.into_iter().flatten().map(|c| c.i))
            .filter_map(|i| self.view.get(i).copied())
            .collect();
        self.hits = hits;
        for (z, _) in &self.hits {
            let Zone::Band { band, item } = *z else {
                continue;
            };
            let drawn: &[usize] = match bands[band].items.get(item) {
                Some(games::Item::Game(g)) => std::slice::from_ref(g),
                Some(games::Item::Collection(c)) => &self.collections[*c].fan,
                _ => &[],
            };
            seen.extend_from_slice(drawn);
        }
        for g in seen {
            let id = &self.games[g].id;
            match self.art_seen.get_mut(id) {
                Some(frame) => *frame = self.frame,
                None => drop(self.art_seen.insert(id.clone(), self.frame)),
            }
            self.stamped(g);
        }
    }

    /// The focused title's band reaches the shell's tray in this far, over the lines' foot.
    pub(crate) fn pinned(&self, k: f64) -> (f32, f32) {
        if self.band_shown() {
            (0.0, (crate::widgets::FOOT_TITLE_H * k) as f32)
        } else {
            (0.0, 0.0)
        }
    }

    /// The focused title on the shell's tray: drawn after the trays, over the lines.
    pub(crate) fn render_pinned(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        fonts: &Fonts,
        ctx: &Ctx,
    ) {
        let ui = ctx.ui;
        if !self.band_shown() {
            return;
        }
        let band = self.title_band(ctx);
        let h = (crate::widgets::FOOT_TITLE_H * k) as f32;
        crate::widgets::Foot {
            title: band.title.as_deref(),
            subtitle: band.subtitle.as_deref(),
            note: band.note,
            deep: false,
            ..Default::default()
        }
        .paint(
            canvas,
            ui,
            fonts,
            Rect::from_ltrb(rect.left, rect.bottom - h, rect.right, rect.bottom),
            (0.0, 0.0),
            k,
        );
    }

    /// What the title band says for the focus: the title and where it comes from, `Store ·
    /// Platform` or `Store · Launcher`, drawn as the data and message read. A coverflow's
    /// covers carry no text, so the band is the one place that names the store there.
    fn title_band(&self, ctx: &Ctx) -> card::TitleBand<'static> {
        let note = self.stale.note();
        let game = match self.zone {
            Zone::Grid => self.focused(),
            _ => self.zone_game(ctx),
        };
        let title = match (self.zone_title(ctx), game) {
            (Some(title), _) => Some(title),
            (None, Some(g)) if g.id == crate::library::DESKTOP_ID => Some(self.desktop_caption()),
            (None, Some(g)) => Some(g.title.clone()),
            (None, None) => None,
        };
        let subtitle = game
            .filter(|g| g.id != crate::library::DESKTOP_ID)
            .map(|g| {
                let store = store_label(&g.store);
                match (g.launcher, g.platform.as_deref().map(str::trim)) {
                    (true, _) => format!("{store} \u{b7} {}", pf_l10n::client::lib_launcher()),
                    (false, Some(p)) if !p.is_empty() => format!("{store} \u{b7} {p}"),
                    _ => store.to_string(),
                }
            });
        card::TitleBand {
            title,
            subtitle,
            note,
        }
    }

    /// The shelf's cover size and its block's height, with a heading on the tab or when the
    /// strip holds both the lead tiles and titles.
    fn shelf_geo(&self, usable: f64, avail: f64, k: f64) -> ShelfGeo {
        let lead = self.lead_count();
        let head = if self.sectioned() || (lead > 0 && lead < self.len()) {
            SHELF_HEAD * k
        } else {
            0.0
        };
        let reserve = (bar::BAR_H + BAR_AIR + SHELF_AIR) * k + head;
        let h = (usable - reserve)
            .max(SHELF_COVER_MIN * k)
            .min(POSTER_H * k)
            .min(avail * 0.9);
        ShelfGeo {
            w: h * 2.0 / 3.0,
            h,
            head,
            block: head + h + SHELF_AIR * k,
        }
    }

    /// Every cover in reach, strip-local, farthest from the cursor first so nearer covers
    /// draw over them. One step off focus a cover shrinks, fades and turns about the edge
    /// facing focus; further ones hold that pose and keep their spacing.
    fn shelf_cards(&self, g: ShelfGeo, width: f64, k: f64, t: f64) -> Vec<ShelfCard> {
        let pitch = g.w + SHELF_SPACING * k;
        let pos = self.anim.pos;
        let cx0 = width / 2.0 + self.bump.pos * k;
        let cy = g.head + SHELF_AIR * k / 2.0 + g.h / 2.0;
        let reach = (width / 2.0 + PLATE_AIR * k) / pitch + 1.0;
        // The span in reach, one wider each side than the float bounds say; the filter decides.
        let first = (pos - reach).floor().max(0.0) as usize;
        let last = (((pos + reach).ceil().max(0.0) as usize).saturating_add(1)).min(self.len());
        let mut out: Vec<ShelfCard> = (first..last)
            .filter(|&i| (i as f64 - pos).abs() <= reach)
            .map(|i| {
                let d = i as f64 - pos;
                let v = d.clamp(-1.0, 1.0);
                let prox = v.abs();
                let ent = self.entrance_at(i.abs_diff(self.entrance_anchor), t);
                let arrive = ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel;
                let side = if (i as i32) < self.cursor { -1.0 } else { 1.0 };
                let turn = (1.0 - ent.travel) * ENTER_TURN_DEG * side;
                let scale = (1.0 - prox * RECEDE_SCALE) * arrive;
                let m = shelf_matrix(
                    (cx0 + d * pitch, cy + (1.0 - ent.travel) * ENTER_RISE * k),
                    (g.w, g.h),
                    scale,
                    -v * ROTATE_DEG + turn,
                    (1.0 - v) * g.w / 2.0,
                    g.h / SHELF_EYE,
                );
                let corners = [(0.0, 0.0), (g.w, 0.0), (0.0, g.h), (g.w, g.h)]
                    .map(|(x, y)| project(&m, x, y));
                let (mut l, mut tp, mut r, mut b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for (x, y) in corners {
                    (l, tp, r, b) = (l.min(x), tp.min(y), r.max(x), b.max(y));
                }
                let dim = f64::from(self.dim(i as i32 == self.cursor));
                ShelfCard {
                    i,
                    m,
                    size: (g.w, g.h),
                    prox,
                    fade: ent.fade * (1.0 - RECEDE_FADE * prox) * dim,
                    bounds: Rect::from_ltrb(l as f32, tp as f32, r as f32, b as f32),
                }
            })
            .collect();
        out.sort_by_key(|c| std::cmp::Reverse((c.i as i32 - self.cursor).abs()));
        out
    }

    /// The shelf as a line: its heading, the covers, and the focused one as its own node so
    /// the plate stands behind it and a press dips it.
    fn shelf_el<'a>(
        &'a self,
        ui: &'a Frame,
        g: ShelfGeo,
        cards: &'a [ShelfCard],
        fonts: &'a Fonts,
        width: f64,
        k: f64,
    ) -> El<'a> {
        let focus = self.cursor.max(0) as usize;
        let lead = self.lead_count();
        // A coverflow is one line: the heading names the group the cursor is in. On the
        // tab it sits on the margin like every row's; on its own it is centred.
        let heading = match (g.head > 0.0, focus >= lead || lead == self.len()) {
            (false, _) => None,
            (true, true) => Some(pf_l10n::client::lib_section_games()),
            (true, false) if lead == 1 => Some(pf_l10n::client::lib_heading_host()),
            (true, false) => Some(pf_l10n::client::lib_section_launchers()),
        };
        let centred = !self.sectioned();
        let strip = El::paint(move |canvas, r| {
            if let Some(label) = heading {
                let tw = f64::from(fonts.measure(label, W::SemiBold, 14.0 * k));
                let x = match centred {
                    true => f64::from(r.center_x()) - tw / 2.0,
                    false => f64::from(r.left),
                };
                card::heading(
                    canvas,
                    ui,
                    fonts,
                    label,
                    x,
                    f64::from(r.top) + g.head * 0.7,
                    k,
                );
            }
            for c in cards.iter().filter(|c| c.i != focus) {
                self.paint_shelf_cover(canvas, ui, fonts, c, (r.left, r.top), k);
            }
        })
        .id(shelf_strip())
        .place(Rect::from_xywh(0.0, 0.0, width as f32, g.block as f32));
        let mut el = El::column().size(width as f32, g.block as f32).child(strip);
        if let Some(c) = cards.iter().find(|c| c.i == focus) {
            let b = c.bounds;
            el = el.child(
                El::paint(move |canvas, r| {
                    self.paint_shelf_cover(
                        canvas,
                        ui,
                        fonts,
                        c,
                        (r.left - b.left, r.top - b.top),
                        k,
                    );
                })
                .id(shelf_cover(focus))
                .focusable((SHELF_CORNER * k) as f32)
                .place(b),
            );
        }
        el
    }

    /// One shelf cover through its transform, `origin` the strip's top-left on screen.
    fn paint_shelf_cover(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        c: &ShelfCard,
        origin: (f32, f32),
        k: f64,
    ) {
        let Some(game) = self.game(c.i) else { return };
        canvas.save();
        canvas.translate(origin);
        canvas.concat_44(&M44::row_major(&c.m.map(|x| x as f32)));
        let crect = Rect::from_wh(c.size.0 as f32, c.size.1 as f32);
        let corner = (SHELF_CORNER * k) as f32;
        let rr = RRect::new_rect_xy(crect, corner, corner);
        canvas.clip_rrect(rr, None, true);
        // Fade and recede ride each piece's paint: a layer per cover is a framebuffer round
        // trip on a tiled GPU, every frame for every neighbour. A placeholder is flat pieces
        // that must recede as one, so it alone keeps a layer.
        let recede = (c.prox > 0.001).then(|| {
            skia_safe::color_filters::matrix_row_major(
                &crate::theme::recede_matrix(ui, c.prox),
                None,
            )
        });
        let art = self.art.get(&game.id);
        let layered = art.is_none() && (c.fade < 0.999 || recede.is_some());
        if layered {
            let mut lp = crate::theme::layer();
            lp.set_alpha_f(c.fade as f32);
            lp.set_color_filter(recede.clone());
            // After the clip so `None` bounds are the cover, not the screen.
            canvas.save_layer(
                &skia_safe::canvas::SaveLayerRec::default()
                    .paint(&lp)
                    .flags(crate::theme::layer_flags(canvas)),
            );
        }
        let alpha = if layered { 1.0 } else { c.fade as f32 };
        match art {
            Some(img) => {
                let src = card::crop(img, crect);
                let mut p = fill(ui.fg(1.0));
                p.set_alpha_f(alpha);
                p.set_color_filter(recede);
                canvas.draw_image_rect_with_sampling_options(
                    img,
                    Some((&src, skia_safe::canvas::SrcRectConstraint::Fast)),
                    crect,
                    art_sampling(),
                    &p,
                );
            }
            None => draw_poster_placeholder(canvas, ui, fonts, Some(game), crect, k, 1.0),
        }
        // The cover's alpha, so a neighbour's badge fades with it.
        if game.running {
            card::running_badge(canvas, fonts, crect, k, alpha);
        }
        let hair = (k as f32).max(1.0);
        canvas.draw_rrect(
            rr.with_inset((hair / 2.0, hair / 2.0)),
            &stroke(ui.fg(0.12 * alpha), hair),
        );
        if layered {
            canvas.restore();
        }
        canvas.restore();
    }

    /// What a list that is not ready says, and the button it offers, centred in a block
    /// `h` tall. A block that runs under the title band, whose top stands `under` above the
    /// clip's foot, centres the copy in what shows above it, so a phone's first screenful
    /// still says it. A pushed or failed shelf with nothing else to stand on focuses the
    /// button.
    #[allow(clippy::too_many_arguments)]
    fn state_el<'a>(
        &'a self,
        ui: &'a Frame,
        fonts: &'a Fonts,
        width: f64,
        h: f64,
        under: f64,
        k: f64,
        t: f64,
        hits: &'a RefCell<Vec<(Zone, Rect)>>,
    ) -> El<'a> {
        let (title, body): (String, String) = match &self.phase {
            LibraryPhase::Error { title, body, .. } => (title.clone(), body.clone()),
            LibraryPhase::Empty => match &self.hidden {
                Some(h) => (
                    pf_l10n::client::lib_hidden_for(&h.name),
                    pf_l10n::client::lib_hidden_none(&h.name),
                ),
                None => (
                    pf_l10n::client::lib_empty_title().into(),
                    pf_l10n::client::lib_empty_body().into(),
                ),
            },
            LibraryPhase::Ready if self.no_match() => (
                pf_l10n::client::lib_no_matches().into(),
                pf_l10n::client::lib_no_match_body(self.query.as_deref().unwrap_or_default()),
            ),
            _ => (String::new(), pf_l10n::client::lib_loading().into()),
        };
        let loading = matches!(self.phase, LibraryPhase::Loading)
            || (matches!(self.phase, LibraryPhase::Ready) && !self.no_match());
        let action = (!self.embedded)
            .then(|| self.state_action())
            .flatten()
            .map(StateAction::label);
        let button_h = BUTTON_H * k;
        let content = 30.0 * k
            + 44.0 * k
            + if action.is_some() {
                18.0 * k + button_h
            } else {
                0.0
            };
        let y0 = ((h - content) / 2.0).max(0.0);
        let copy = El::paint(move |canvas, r| {
            let cx = f64::from(r.center_x());
            // Only ever up from `y0`: the button keeps its laid-out place under the copy.
            let shown = canvas
                .local_clip_bounds()
                .map_or(h, |c| (f64::from(c.bottom - r.top) - under).min(h));
            let top = f64::from(r.top) + ((shown - content) / 2.0).clamp(0.0, y0);
            let max_w = (600.0 * k).min(width * 0.85);
            if loading {
                crate::theme::spinner(canvas, ui, cx, top + 14.0 * k, 16.0 * k, t);
            } else {
                fonts.centered(
                    canvas,
                    &title,
                    W::Bold,
                    22.0 * k,
                    ui.fg(1.0),
                    cx,
                    top,
                    max_w,
                );
            }
            fonts.centered(
                canvas,
                &body,
                W::Regular,
                14.0 * k,
                ui.fg(0.6),
                cx,
                top + 36.0 * k,
                max_w,
            );
        })
        .place(Rect::from_xywh(0.0, 0.0, width as f32, h as f32));
        let mut el = El::column().size(width as f32, h as f32).child(copy);
        if let Some(label) = action {
            let bw = button_w(fonts, label, k);
            let r = Rect::from_xywh(
                ((width - bw) / 2.0) as f32,
                (y0 + content - button_h) as f32,
                bw as f32,
                button_h as f32,
            );
            el = el.child(
                El::paint(move |canvas, r| {
                    hits.borrow_mut().push((Zone::State, r));
                    button(canvas, ui, fonts, label, r, k);
                })
                .id(games::state_id())
                .focusable((button_h / 2.0) as f32)
                .place(r),
            );
        }
        el
    }
}

impl ScreenView for LibraryScreen {
    /// OK went down: the plate dips under the focused poster.
    fn press(&mut self) {
        self.grid.get_mut().press();
    }

    fn title(&self) -> String {
        let mut t = match &self.host.pin {
            Some(p) => format!("{} \u{b7} {}", self.host.name, p.name),
            None => self.host.name.clone(),
        };
        if let Some(label) = &self.filter_label {
            t.push_str(" \u{b7} ");
            t.push_str(label);
        }
        t
    }

    /// The pad. Off the field, [`games`] routes it between lines; on it, the grid or the
    /// shelf moves its cursor. Under the Hosts row the home owns the lines.
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        self.sync(ctx.library);
        self.adopt_settings(ctx);
        if self.embedded {
            if matches!(self.phase, LibraryPhase::Ready) {
                return self.grid_menu(ev, fx);
            }
            if ev == MenuEvent::Back {
                fx.pop();
            }
            return None;
        }
        if let Some(pulse) = self.zone_menu(ev, ctx, fx) {
            return pulse;
        }
        match self.view_mode {
            LibraryView::Grid => self.grid_menu(ev, fx),
            LibraryView::Shelf => match ev {
                MenuEvent::Move(MenuDir::Left) => self.step(-1, false),
                MenuEvent::Move(MenuDir::Right) => self.step(1, false),
                MenuEvent::JumpBack => self.step(-JUMP, true),
                MenuEvent::JumpForward => self.step(JUMP, true),
                _ => self.ready_action(ev, fx),
            },
        }
    }

    /// A finger drag on the screen's scrolls: the chips line or a band sideways, else the
    /// lines up and down; a lift flings them.
    fn pan(&mut self, p: Pointer) -> bool {
        let mut bands: Vec<usize> = Vec::new();
        for (z, _) in &self.hits {
            if let Zone::Band { band, .. } = z {
                if !bands.contains(band) {
                    bands.push(*band);
                }
            }
        }
        let tree = self.grid.get_mut();
        if tree.drag(games::chips_id(), p) || bands.iter().any(|b| tree.drag(games::band_id(*b), p))
        {
            return true;
        }
        let taken = tree.drag(Id::new(GRID, 0), p);
        if taken && matches!(p.kind, PointerKind::PanStart { .. }) {
            self.follow = false;
        }
        taken
    }

    /// Hover focuses; a press on the focused card launches, on another brings it to focus.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        match p.kind {
            PointerKind::Scroll { up } => {
                // One card on the shelf, one row on the grid.
                if self.view_mode == LibraryView::Grid {
                    self.grid_move(if up { GridDir::Up } else { GridDir::Down });
                } else {
                    self.step(if up { -1 } else { 1 }, false);
                }
                true
            }
            // Hover focuses, so the press that follows opens the card rather than reaching
            // it. A touchscreen sends Press with no Move first, so its two-press path stands.
            PointerKind::Move => {
                if let Some(same) = self.zone_pointer(p, false) {
                    return !same;
                }
                match self.card_under(p) {
                    Some(i) if i != self.cursor as usize || self.zone != Zone::Grid => {
                        self.cursor = i as i32;
                        self.zone = Zone::Grid;
                        self.seat_grid_col();
                        true
                    }
                    _ => false,
                }
            }
            PointerKind::Press => {
                if let Some(ok) = self.zone_pointer(p, true) {
                    if ok {
                        self.menu(MenuEvent::Confirm, ctx, fx);
                    }
                    return true;
                }
                match self.card_under(p) {
                    Some(i) if i == self.cursor as usize && self.zone == Zone::Grid => {
                        self.menu(MenuEvent::Confirm, ctx, fx);
                        true
                    }
                    Some(i) => {
                        self.cursor = i as i32;
                        self.zone = Zone::Grid;
                        self.seat_grid_col();
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// What a screen reader speaks: a pill and whether it is applied, the state's button,
    /// or the title the band shows. Nothing while a plain shelf is still loading.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        match self.zone {
            Zone::Bar(i) if !self.embedded => {
                let pill = bar::Pill::all(true)[i];
                let group = match pill {
                    bar::Pill::Sort(_) => pf_l10n::client::lib_sort(),
                    bar::Pill::View(_) => pf_l10n::client::lib_view(),
                    bar::Pill::Search => return Some(pf_l10n::client::lib_search_titles().into()),
                };
                let mut said = format!("{group} {}", pill.label());
                if self.applied().contains(&i) {
                    said = format!("{said}, {}", pf_l10n::console::console_lib_selected_a11y());
                }
                return Some(said);
            }
            Zone::State if !self.embedded => {
                return self.state_action().map(|a| a.label().to_string())
            }
            _ => {}
        }
        if !self.embedded {
            if let Some(title) = self.zone_title(ctx) {
                return Some(title);
            }
        }
        if !matches!(self.phase, LibraryPhase::Ready) {
            return None;
        }
        let game = self.focused()?;
        Some(if game.id == crate::library::DESKTOP_ID {
            self.desktop_caption()
        } else {
            game.title.clone()
        })
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if !self.embedded {
            if let Some(hints) = self.zone_hints(ctx) {
                return hints;
            }
        }
        if !matches!(self.phase, LibraryPhase::Ready) || self.focused().is_none() {
            return vec![Hint::new(HintKey::Back, pf_l10n::common::common_back())];
        }
        // Confirm and Secondary both bring a title back, so the legend lists each.
        if let Some(h) = &self.hidden {
            let show = pf_l10n::client::lib_show_for(&h.name);
            return vec![
                Hint::new(HintKey::Confirm, show.clone()),
                Hint::new(HintKey::Secondary, show),
                Hint::new(HintKey::Back, pf_l10n::common::common_back()),
            ];
        }
        let desktop = self
            .focused()
            .is_some_and(|g| g.id == crate::library::DESKTOP_ID);
        let running = self.focused().is_some_and(|g| g.running);
        let launcher = self.focused().is_some_and(|g| g.launcher);
        let ok = match (desktop, running, launcher) {
            // The desktop tile resumes when the host has a game up, and it is the ONE tile
            // that never launches anything.
            (true, _, _) if !self.host.running.is_empty() => pf_l10n::client::lib_resume(),
            (true, _, _) => pf_l10n::client::lib_desktop_action(),
            (_, true, _) => pf_l10n::client::lib_resume(),
            (_, false, true) => pf_l10n::common::common_open(),
            (_, false, false) => pf_l10n::common::common_play(),
        };
        vec![
            Hint::new(HintKey::Confirm, ok),
            Hint::new(HintKey::Secondary, pf_l10n::console::console_lib_options()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }

    // The shelf view draws its focus outside el: titles to walk are its targets.
    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        self.draw(canvas, rect, k, dt, fonts, ctx);
        ctx.ui.el.claim(usize::from(self.has_titles()));
    }
}

/// The field's metrics this frame, px: the sizes its tree is built from. Where a line or a
/// row lands is the layout's to say ([`LibraryScreen::focus_span`]).
#[derive(Clone, Copy)]
struct FieldGeom {
    shape: GridShape,
    /// A grid cell, and the card under it with its caption.
    cw: f64,
    ch: f64,
    card_h: f64,
    pitch_x: f64,
    gap_y: f64,
    grid_w: f64,
    heading_h: f64,
    /// The games section's first row when the launchers hold rows of their own.
    split_row: Option<usize>,
    shelf: Option<ShelfGeo>,
    /// Width inside the edges, height above the band, height to the screen's foot.
    avail: f64,
    usable: f64,
    view_h: f64,
    /// The scroll's bottom inset.
    pad: f64,
    /// The state card's block: its own height among the tab's rows, else the view.
    state_h: f64,
    /// The air a reveal keeps round the focused item.
    breath: f64,
}

/// Where a scroll standing at `stood` goes to show an item at `top`, `h` tall, with `breath`
/// round it, in a view `usable` tall: only as far as it takes, and a line taller than the
/// view shows its top. Never centred.
fn reveal(stood: f64, top: f64, h: f64, usable: f64, breath: f64) -> f64 {
    let mut want = stood;
    if top + h + breath > want + usable {
        want = top + h + breath - usable;
    }
    if top - breath < want {
        want = top - breath;
    }
    want
}

/// The shelf's metrics this frame, px: cover size, heading, and the whole block.
#[derive(Clone, Copy)]
struct ShelfGeo {
    w: f64,
    h: f64,
    head: f64,
    block: f64,
}

/// One cover on the shelf: its transform and projected bounds, strip-local, and how far
/// it has receded (0 focused, 1 one step off or more).
struct ShelfCard {
    i: usize,
    m: [f64; 16],
    size: (f64, f64),
    prox: f64,
    fade: f64,
    bounds: Rect,
}

#[cfg(test)]
mod tests;
