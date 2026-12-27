//! Find a title on this host's shelf by name. The console's keyboard types it, or the
//! device's own (Steam's on a Deck); searching swaps this screen for the shelf filtered to
//! the titles whose name contains it, so Back from the results lands on the whole shelf.
//!
//! [`Search`] is the screen's state, and [`Search::step`] the one place it acts. [`view`] is what it
//! looks like.

use crate::art::Decoded;
use crate::glyphs::{Hint, HintKey};
use crate::model::HostRow;
use crate::screens::library::{AgeLimit, LibraryScreen};
use crate::screens::{Ctx, Device, Focus, Outbox, Screen, ScreenState};
use crate::view::kit::{Typed, Typing};
use crate::widgets::Entry;
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::client;

mod view;

/// What the rows are called.
const QUERY: &str = "query";
const SEARCH: &str = "search";

pub(crate) struct Search {
    /// Boxed, as it is large and every other screen would take as much room.
    host: Box<HostRow>,
    /// Covers the shelf already decoded, handed on so the results show them at once.
    art: Decoded,
    /// The shelf's age filter, which the results share.
    pub(crate) age: AgeLimit,
    query: String,
    /// Set while the field is open.
    open: Option<Typing>,
}

pub(crate) enum Msg {
    /// OK on the field.
    Open,
    /// OK on the Search row.
    Search,
    Typed(Typed),
}

impl Search {
    /// Opens typing: the field is the only reason to be here.
    pub(crate) fn new(host: &HostRow, art: &Decoded, device: &Device) -> Search {
        Search {
            host: Box::new(host.clone()),
            art: art.clone(),
            age: AgeLimit::default(),
            query: String::new(),
            open: Some(Typing::new(device)),
        }
    }

    /// Swap in the shelf of matches. An empty query goes back to typing instead.
    fn search(&mut self, ctx: &Ctx, fx: &mut Outbox) -> MenuPulse {
        let query = self.query.trim();
        if query.is_empty() {
            self.open.get_or_insert_with(|| Typing::new(ctx.device));
            return MenuPulse::Boundary;
        }
        let mut shelf = LibraryScreen::new(&self.host);
        shelf.set_query(query);
        shelf.adopt_art(self.art.clone());
        shelf.state_mut().age = self.age.clone();
        fx.replace(Screen::Library(shelf));
        MenuPulse::Confirm
    }

    /// A query takes any printable character. Return closes the keyboard onto the Search row, so
    /// that the next one searches; Back closes it onto the field.
    fn typed(&mut self, typed: Typed, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let on = typed == Typed::Return;
        let admits = |_: &str, c: char| !c.is_control();
        let (entry, pulse) = (self.open.as_mut()?).step(typed, &mut self.query, admits, fx);
        match entry {
            Entry::Stay => return pulse,
            Entry::Done => return Some(self.search(ctx, fx)),
            Entry::Close => self.open = None,
        }
        let row = if on { SEARCH } else { QUERY };
        fx.focus = Some(Focus::On(row.into()));
        pulse
    }
}

impl ScreenState for Search {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Open => {
                self.open = Some(Typing::new(ctx.device));
                Some(MenuPulse::Confirm)
            }
            Msg::Search => Some(self.search(ctx, fx)),
            Msg::Typed(typed) => self.typed(typed, ctx, fx),
        }
    }

    fn title(&self) -> String {
        client::lib_search_host(&self.host.name)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(open) = &self.open {
            return open.hints(ctx.device, client::lib_search());
        }
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, pf_l10n::common::common_cancel()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Key;
    use crate::screens::Nav;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};

    /// The search of the host Desk, on a device whose own keyboard types or not.
    fn bed(system_keyboard: bool) -> Testbed<Hosted<Search>> {
        let host = HostRow {
            addr: "10.0.0.5".into(),
            mgmt_port: 9778,
            ..HostRow::fixture("aa", "Desk")
        };
        let device = Device {
            system_keyboard,
            ..Device::test()
        };
        let search = Search::new(&host, &Decoded::new(), &device);
        let mut bed = Testbed::new(Hosted::of(search), &[]);
        bed.device = device;
        bed
    }

    /// Typed text becomes the query, and searching swaps in the filtered shelf.
    #[test]
    fn typing_then_searching_opens_the_matching_shelf() {
        let mut bed = bed(false);
        assert!(bed.screen.open.is_some(), "it opens typing");
        bed.text("star");
        bed.pad(MenuEvent::Back);
        assert!(
            bed.screen.open.is_none() && bed.fx.nav.is_none(),
            "Back only closes the keyboard"
        );
        bed.frames(1);
        assert_eq!(bed.focus().as_deref(), Some(QUERY));
        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        let Some(Nav::Replace(screen)) = bed.fx.nav else {
            panic!("the results replace the search");
        };
        let Screen::Library(shelf) = *screen else {
            panic!("a shelf");
        };
        use crate::screens::ScreenView;
        assert_eq!(shelf.title(), "Desk \u{b7} \u{201c}star\u{201d}");
    }

    /// Nothing typed: searching goes back to the keyboard instead of an empty shelf.
    #[test]
    fn an_empty_query_keeps_typing() {
        let mut bed = bed(true);
        bed.text("   ");
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.nav.is_none());
        assert!(bed.screen.open.is_some());
    }

    /// The first Return on a hardware keyboard closes the field onto the Search row, and the next
    /// one searches.
    #[test]
    fn a_second_return_searches() {
        let mut bed = bed(false);
        bed.frames(1);
        bed.text("star");
        bed.key(Key::Return);
        assert!(bed.screen.open.is_none() && bed.fx.nav.is_none());
        assert_eq!(bed.focus().as_deref(), Some(SEARCH));
        bed.pad(MenuEvent::Confirm);
        assert!(matches!(bed.fx.nav, Some(Nav::Replace(_))));
    }

    #[test]
    fn the_keyboard_comes_and_goes_by_the_rules() {
        let steps: [fn(&mut Testbed<_>); 3] = [
            |bed| _ = bed.pad(MenuEvent::Back),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Up),
        ];
        Testbed::walk(|| bed(false), 400, &steps);
    }

    /// The search and its shelf word themselves from pf-l10n: `[…]` under `en-XA`.
    #[test]
    fn search_reads_the_pseudo_language() {
        let bed = bed(false);
        pf_l10n::with_language("en-XA", || {
            let title = bed.screen.title();
            assert!(title.starts_with('[') && title.contains("Desk"), "{title}");
        });
    }
}
