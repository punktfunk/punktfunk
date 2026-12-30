//! A title's page: its picture as the room, its name or logo, what a person can do with it, and what
//! is known of it. X on a cover opens it, and Details in that cover's options.
//!
//! The page keeps the title and the host that it was opened on, and takes what the console's lists
//! say of both since ([`TitlePage::frame`]). A title that has left the list keeps its page.
//!
//! What it does and says of a title is [`TitleMenu`]'s, whose rows open over the page with Y.
//! [`view`] is what it looks like.

use crate::anim::FOCUS_RESTS;
use crate::art::pictures::{Behind, NameLine, TitleArt};
use crate::art::{ArtBudget, Covers, Pic};
use crate::glyphs::{Hint, HintKey};
use crate::library::{LibraryGame, LibraryShared};
use crate::model::HostRow;
use crate::screens::title_menu::{self, Action, TitleMenu};
use crate::screens::{Ctx, Outbox, Screen, ScreenState};
use crate::view::kit::{logo_size, room_size};
use crate::view::Hosted;
use pf_client_core::library::ArtKind;
use pf_client_core::menu_nav::MenuPulse;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) mod view;

/// The pictures that a page draws large. The pages of a title share one, so that the next one has
/// what the last one showed.
pub(crate) type SharedArt = Rc<RefCell<TitleArt>>;

/// What the title's cover is called on each page that shows it ([`flies_as`]).
///
/// [`flies_as`]: crate::render::Attr::FliesAs
pub(crate) fn flies_as(id: &str) -> String {
    format!("title {id}")
}

/// The pictures of a title that the screen which leads to its page has.
#[derive(Clone, Default)]
pub(crate) struct Pictures {
    pub(crate) art: SharedArt,
    /// Its cover, once that is decoded.
    pub(crate) cover: Option<Pic>,
}

/// The pictures of one title that its page draws large, and the wait for that title.
pub(crate) struct Large {
    art: SharedArt,
    /// What is behind the page: nothing until its picture is there, which stays while a sharper one is on
    /// its way.
    room: Behind,
    line: NameLine,
}

/// The actions that stand on the page as buttons, the first one filled.
const BUTTONS: [Action; 4] = [
    Action::Play,
    Action::Favorite,
    Action::BindPreset,
    Action::CopyLink,
];

/// Where focus can be on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Button(Action),
    /// What is known of the title, on a screen that does not show all of it at once.
    Facts,
}

pub(crate) struct TitlePage {
    /// The title and its host, and what can be done with them.
    about: TitleMenu,
    /// The host's list that `about` was last read from.
    list: Option<u64>,
    on: Stop,
    covers: Box<Covers>,
    large: Large,
    pub(super) menu: title_menu::Open,
}

/// What the last frame drew.
pub(crate) struct Seen {
    k: f64,
    /// The size of the page at rest, px.
    page: Option<(f32, f32)>,
}

pub(crate) enum Msg {
    On(Stop),
    /// OK on a button.
    Do(Action),
    Options,
    Menu(title_menu::Msg),
    Frame(Seen),
}

impl TitlePage {
    pub(crate) fn new(host: &HostRow, game: &LibraryGame, pictures: Pictures) -> TitlePage {
        let mut covers = Box::<Covers>::default();
        let cover = pictures.cover.map(|cover| (game.id.clone(), cover.0));
        covers.art = Rc::new(cover.into_iter().collect());
        TitlePage {
            about: TitleMenu::new(host, game, None),
            list: None,
            on: Stop::Button(Action::Play),
            covers,
            large: Large::new(pictures.art, game),
            menu: title_menu::Open::default(),
        }
    }

    /// The page as a screen.
    pub(crate) fn screen(host: &HostRow, game: &LibraryGame, pictures: Pictures) -> Screen {
        Screen::Title(Hosted::of(TitlePage::new(host, game, pictures)))
    }

    /// The buttons of this title on this device, in order.
    fn buttons(&self, ctx: &Ctx) -> Vec<Action> {
        let offered = |a: &Action| self.about.offers(*a, ctx.device);
        BUTTONS.into_iter().filter(offered).collect()
    }

    /// A picture lies behind the page, so what lies over it is dark glass.
    pub(crate) fn on_picture(&self) -> bool {
        self.large.room != Behind::Nothing
    }

    fn cover(&self) -> Option<Pic> {
        let cover = self.covers.poster(&self.about.game.id);
        cover.cloned().map(Pic)
    }

    /// Takes what the lists say now of the title and its host, and asks for the pictures.
    fn frame(&mut self, seen: &Seen, ctx: &Ctx) {
        self.about.follow(&mut self.list, ctx);
        let game = self.about.game.clone();
        let budget = ArtBudget::of(ctx.device);
        let covers = &mut *self.covers;
        (covers.art_k, covers.t, covers.art_budget) = (seen.k, ctx.t, budget);
        let one = std::slice::from_ref(&*game);
        covers.place(&[0], 1);
        covers.saw(one, vec![0]);
        covers.sync(ctx.library, &self.about.host.fp_hex, one, &[0]);
        covers.frame = covers.frame.wrapping_add(1);
        if let Some(page) = seen.page {
            let screen = (whole(page, seen.k, ctx), seen.k);
            (self.large).ask(&game, screen, ctx.library, budget, ctx.t);
        }
    }
}

impl Large {
    /// What `art` has of `game` already.
    pub(crate) fn new(art: SharedArt, game: &LibraryGame) -> Large {
        let (behind, logo) = pictures_of(&mut art.borrow_mut(), game, None);
        let room = match behind {
            Behind::Waits => Behind::Nothing,
            there => there,
        };
        let line = NameLine::new(logo);
        Large { art, room, line }
    }

    /// Asks for the pictures of `game` on a `screen` of that size, px, and that scale, and takes those
    /// that have come. Once a frame, `t` the console's clock.
    pub(crate) fn ask(
        &mut self,
        game: &LibraryGame,
        screen: ((f64, f64), f64),
        library: &LibraryShared,
        budget: ArtBudget,
        t: f64,
    ) {
        let mut art = self.art.borrow_mut();
        let (behind, logo) = pictures_of(&mut art, game, Some(screen));
        if behind != Behind::Waits {
            self.room = behind;
        }
        self.line.follow(logo, t);
        art.sync(library, budget, t);
    }

    /// `game` has a picture made for a page, so its cover does not stand on it.
    fn has_wide(&self, game: &LibraryGame) -> bool {
        self.art.borrow().can(game, ArtKind::Wide)
    }
}

/// The size of the whole screen around a page of `room`, px: under the bars and the insets too.
pub(crate) fn whole(room: (f32, f32), k: f64, ctx: &Ctx) -> (f64, f64) {
    let [left, top, right, foot] = ctx.ui.past.get().map(|side| side * k);
    let (w, h) = (f64::from(room.0), f64::from(room.1));
    (w + left + right, h + top + foot)
}

/// What a page about `game` has behind it, and the logo on that: `Some(None)` while it is on its way.
/// With the size of the `screen`, px, and its scale it asks `art` for both. A blurred cover shows no
/// picture that a logo belongs on.
pub(crate) fn pictures_of(
    art: &mut TitleArt,
    game: &LibraryGame,
    screen: Option<((f64, f64), f64)>,
) -> (Behind, Option<Option<Pic>>) {
    let ((w, h), k) = screen.unwrap_or(((0.0, 0.0), 1.0));
    // A place of no size is not asked for.
    let behind = art.behind(game, room_size(w, h));
    let blurred = !art.can(game, ArtKind::Wide) && !art.is_tall();
    let logo = (art.can(game, ArtKind::Logo) && !blurred).then(|| {
        if screen.is_some() {
            art.want(&game.id, ArtKind::Logo, logo_size(w / k, k));
        }
        let logo = art.get(&game.id, ArtKind::Logo);
        logo.map(|p| Pic(p.image.clone()))
    });
    (behind, logo)
}

/// Asks for the pictures of the page that a press on the title in focus would open, so that they are
/// there before the press.
#[derive(Default)]
pub(crate) struct Ahead {
    /// The title in focus, by its id, and since when.
    on: Option<(String, f64)>,
}

impl Ahead {
    /// Once a frame, with the `game` in focus on a page of `room`, px, at scale `k`. Comes before what
    /// else the page wants of `art`: the title in focus is the last to go without.
    pub(crate) fn frame(
        &mut self,
        art: &SharedArt,
        game: Option<&LibraryGame>,
        (room, k): (Option<(f32, f32)>, f64),
        ctx: &Ctx,
    ) {
        let on = self.on.take();
        let (Some(game), Some(room)) = (game, room) else {
            return;
        };
        let (w, h) = whole(room, k, ctx);
        art.borrow_mut().on_page(room_size(w, h));
        let on = on.filter(|on| on.0 == game.id);
        let (id, since) = on.unwrap_or_else(|| (game.id.clone(), ctx.t));
        if ctx.t - since >= FOCUS_RESTS {
            pictures_of(&mut art.borrow_mut(), game, Some(((w, h), k)));
        }
        self.on = Some((id, since));
    }
}

impl ScreenState for TitlePage {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(stop) => {
                self.on = stop;
                Some(MenuPulse::Move)
            }
            Msg::Do(action) => {
                self.about.run(action, ctx, fx);
                Some(MenuPulse::Confirm)
            }
            Msg::Options => {
                self.menu.raise(self.about.clone());
                Some(MenuPulse::Open)
            }
            Msg::Menu(msg) => self.menu.step(msg, ctx, fx),
            Msg::Frame(seen) => {
                self.frame(&seen, ctx);
                None
            }
        }
    }

    fn title(&self) -> String {
        self.about.game.title.clone()
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(hints) = self.menu.hints() {
            return hints;
        }
        let ok = match self.on {
            Stop::Button(Action::Play) => Some(self.about.label(Action::Play, ctx)),
            Stop::Button(_) => Some(pf_l10n::common::common_select().into()),
            Stop::Facts => None,
        };
        let ok = ok.map(|ok| Hint::new(HintKey::Confirm, ok));
        let rest = [
            Hint::new(HintKey::Secondary, pf_l10n::console::console_hint_options()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ];
        ok.into_iter().chain(rest).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests;
