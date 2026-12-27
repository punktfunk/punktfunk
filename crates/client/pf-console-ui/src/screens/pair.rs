//! PIN pairing on the controller console — counterpart of the desktop PairSheet.
//!
//! Type the PIN the host shows (on the on-screen keyboard, or the device's own).
//! SPAKE2 runs on the binary's service thread; success pins the host and the
//! shell pops Home. A discovered host with an advertised fingerprint also
//! offers Request access (connect and wait for operator approval). A typed
//! host with no advert, and a host whose identity changed, are PIN-only.
//!
//! [`Pair`] is the screen's state, and [`Pair::step`] the one place it acts. The shell tells it
//! that a pairing failed ([`Msg::Failed`]). [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow, RequestKey};
use crate::screens::{Admits, Ctx, Focus, Outbox, ScreenState};
use crate::view::kit::{Typed, Typing};
use crate::widgets::{permits, Charset, Entry};
use pf_client_core::menu_nav::MenuPulse;

mod view;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Pin,
    Device,
}

/// One row of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    RequestAccess,
    Field(Field),
    Pair,
}

impl Role {
    /// What its row is called.
    fn id(self) -> String {
        format!("{self:?}")
    }
}

/// The ways to pair a screen offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// The PIN, and Request access where the host advertised a fingerprint.
    Any,
    /// The PIN alone: the host's identity changed. A request would pin the old identity, and
    /// the person at the host could not tell which device asks.
    PinOnly,
}

/// What the host has yet to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// Its operator approves this device, or not.
    Access,
    /// The PIN is right, or not.
    Pin,
}

pub(crate) struct Pair {
    host_name: String,
    addr: String,
    port: u16,
    /// Empty = typed host with no advert, so no Request access row.
    fp_hex: String,
    offer: Offer,
    pin: String,
    device: String,
    /// The field a person types into.
    open: Option<(Field, Typing)>,
    /// Set with the command, so that a second A cannot send another one before the service thread
    /// sees it.
    asked: Option<Asked>,
    error: Option<String>,
    /// The ceremony this screen last sent. Another one's phase is not shown here.
    req: Option<RequestKey>,
}

#[derive(Debug)]
pub(crate) enum Msg {
    /// OK on a row.
    Pick(usize),
    Typed(Typed),
    /// The pairing this screen asked for failed, and why. One that succeeds closes the screen.
    Failed(String),
    Back,
}

impl Pair {
    pub(crate) fn new(host: &HostRow, device_name: &str, offer: Offer) -> Pair {
        Pair {
            host_name: host.name.clone(),
            addr: host.addr.clone(),
            port: host.port,
            fp_hex: host.fp_hex.clone(),
            offer,
            pin: String::new(),
            device: device_name.to_string(),
            open: None,
            asked: None,
            error: None,
            req: None,
        }
    }

    /// Fixed when the screen opens, so the row list never reshuffles mid-ceremony.
    pub(crate) fn can_request(&self) -> bool {
        self.offer == Offer::Any && !self.fp_hex.is_empty()
    }

    fn roles(&self) -> Vec<Role> {
        let request = self.can_request().then_some(Role::RequestAccess);
        let rest = [
            Role::Field(Field::Pin),
            Role::Field(Field::Device),
            Role::Pair,
        ];
        request.into_iter().chain(rest).collect()
    }

    pub(crate) fn host_name(&self) -> &str {
        &self.host_name
    }

    /// This screen sent `req`: its phases are this screen's to show.
    pub(crate) fn sent(&self, req: &RequestKey) -> bool {
        self.req.as_ref() == Some(req)
    }

    /// Waits for the answer to `what` under a fresh key for a ceremony with this host.
    fn ask(&mut self, what: Asked) -> RequestKey {
        let req = RequestKey::new(&format!("{}:{}", self.addr, self.port));
        (self.asked, self.error) = (Some(what), None);
        self.req = Some(req.clone());
        req
    }

    fn can_pair(&self) -> bool {
        !self.pin.trim().is_empty() && self.asked.is_none()
    }

    /// The name the host lists this device under: the typed one, else the device's own.
    fn device_name(&self, ctx: &Ctx) -> String {
        match self.device.trim() {
            "" => ctx.device.name.clone(),
            typed => typed.to_string(),
        }
    }

    /// Whether field `f` takes a character after its text. PINs are 4 digits today; 8 is
    /// headroom, not a passphrase.
    fn admits(f: Field) -> Admits {
        match f {
            Field::Pin => |text, ch| permits(Charset::Digits, ch) && text.chars().count() < 8,
            Field::Device => |_, ch| permits(Charset::Free, ch),
        }
    }

    /// Opens field `f`, and focus goes to its row from wherever it is.
    fn open(&mut self, f: Field, ctx: &Ctx, fx: &mut Outbox) {
        let typing = match f {
            Field::Pin => Typing::digits(ctx.device),
            Field::Device => Typing::new(ctx.device),
        };
        self.open = Some((f, typing));
        fx.focus = Some(Focus::On(Role::Field(f).id()));
    }

    fn typed(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        let (f, typing) = self.open.as_mut()?;
        let text = match f {
            Field::Pin => &mut self.pin,
            Field::Device => &mut self.device,
        };
        let (entry, pulse) = typing.step(typed, text, Self::admits(*f), fx);
        if entry != Entry::Stay {
            self.open = None;
        }
        pulse
    }

    fn pick(&mut self, role: Role, ctx: &Ctx, fx: &mut Outbox) {
        match role {
            Role::RequestAccess if self.asked.is_none() => {
                let req = self.ask(Asked::Access);
                fx.cmds.push(ConsoleCmd::RequestAccess {
                    addr: self.addr.clone(),
                    port: self.port,
                    fp_hex: self.fp_hex.clone(),
                    device_name: self.device_name(ctx),
                    req,
                });
            }
            Role::Field(f) => self.open(f, ctx, fx),
            Role::Pair if self.can_pair() => {
                let req = self.ask(Asked::Pin);
                fx.cmds.push(ConsoleCmd::Pair {
                    addr: self.addr.clone(),
                    port: self.port,
                    pin: self.pin.trim().to_string(),
                    device_name: self.device_name(ctx),
                    req,
                });
            }
            // No PIN yet, or Request while the host has not answered: open the PIN field, not a
            // dead press.
            Role::RequestAccess | Role::Pair => self.open(Field::Pin, ctx, fx),
        }
    }
}

impl ScreenState for Pair {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Pick(i) => {
                self.pick(self.roles()[i], ctx, fx);
                Some(MenuPulse::Confirm)
            }
            Msg::Typed(typed) => self.typed(typed, fx),
            Msg::Failed(why) => {
                (self.asked, self.error) = (None, Some(why));
                None
            }
            // Back withdraws a request that waits on the host's operator. A PIN ceremony runs
            // on: the host ends it on its own, and a success still pins and toasts globally.
            Msg::Back => {
                if let Some(req) = self
                    .req
                    .clone()
                    .filter(|_| self.asked == Some(Asked::Access))
                {
                    fx.cmds.push(ConsoleCmd::CancelPair { req });
                }
                fx.pop();
                None
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::client::pair_title(self.host_name())
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some((_, typing)) = &self.open {
            return typing.hints(ctx.device, pf_l10n::common::common_done());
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
    use crate::motionprobe::{Rules, DT};
    use crate::screens::{Nav, ScreenView};
    use crate::testbed::Testbed;
    use crate::theme::Frame;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::Rect;
    use MenuDir::{Down, Up};

    type Bed = Testbed<Hosted<Pair>>;

    fn host() -> HostRow {
        HostRow {
            addr: "10.0.0.7".into(),
            fp_hex: String::new(),
            paired: false,
            ..HostRow::fixture("10.0.0.7:9777", "Tower")
        }
    }

    /// A host that advertised its fingerprint.
    fn advert() -> HostRow {
        HostRow {
            fp_hex: "abcd".into(),
            ..host()
        }
    }

    fn bed(host: &HostRow, offer: Offer) -> Bed {
        let mut bed = Testbed::new(Hosted::of(Pair::new(host, "deck", offer)), &[]);
        bed.device.name = "deck".into();
        bed
    }

    impl Bed {
        /// OK on the row that is `steps` down from the one with focus.
        fn ok(&mut self, steps: usize) {
            (0..steps).for_each(|_| _ = self.go(Down));
            self.pad(MenuEvent::Confirm);
        }

        fn fails(&mut self, why: &str) {
            self.with(|s, ctx, fx| s.tell(Msg::Failed(why.into()), ctx, fx));
        }

        fn sent(&mut self) -> Vec<ConsoleCmd> {
            std::mem::take(&mut self.fx.cmds)
        }
    }

    #[test]
    fn pair_submits_with_pin_and_device_fallback() {
        let mut bed = bed(&host(), Offer::Any);
        bed.device.name = "living-room-deck".into();
        bed.screen.state_mut().device.clear(); // empty field falls back to `&ctx.device.name`
        bed.ok(0);
        bed.text("1234");
        bed.key(crate::input::Key::Return);
        bed.ok(2);
        assert!(matches!(
            bed.sent().first(),
            Some(ConsoleCmd::Pair { pin, device_name, .. })
                if pin == "1234" && device_name == "living-room-deck"
        ));
        assert_eq!(bed.screen.asked, Some(Asked::Pin));
        bed.ok(0);
        assert!(bed.sent().is_empty());
    }

    #[test]
    fn request_access_pairs_without_connecting() {
        let mut bed = bed(&advert(), Offer::Any);
        assert_eq!(
            bed.screen.roles().len(),
            4,
            "Request Access + PIN + Device + Pair"
        );
        bed.ok(0);
        assert!(matches!(
            bed.sent().first(),
            Some(ConsoleCmd::RequestAccess { fp_hex, device_name, .. })
                if fp_hex == "abcd" && device_name == "deck"
        ));
        assert!(bed.fx.connect.is_none(), "a request never streams");
        assert!(bed.fx.nav.is_none(), "the screen waits for the answer");
        assert_eq!(bed.screen.asked, Some(Asked::Access));
        // The waiting row carries this device's code, for the host's console to match.
        let code = "4F2A 91C3 07BE D512";
        let note = view::rows(&bed.screen, Some(code)).remove(0).note;
        assert!(note.is_some_and(|n| n.contains(code)));
        assert!(view::rows(&bed.screen, None)[0].note.is_none());
    }

    #[test]
    fn no_request_access_without_an_advert() {
        let s = Pair::new(&host(), "deck", Offer::Any);
        assert!(!s.can_request());
        assert_eq!(s.roles().len(), 3, "PIN + Device + Pair only");
    }

    /// An advertised host offers both ways, unless its identity changed: then the PIN alone,
    /// and OK on the first row opens the PIN field rather than sending a request.
    #[test]
    fn a_changed_identity_offers_the_pin_alone() {
        let roles = |offer| Pair::new(&advert(), "deck", offer).roles();
        let pin = [
            Role::Field(Field::Pin),
            Role::Field(Field::Device),
            Role::Pair,
        ];
        assert_eq!(roles(Offer::Any)[0], Role::RequestAccess);
        assert_eq!(roles(Offer::Any)[1..], pin);
        assert_eq!(roles(Offer::PinOnly), pin);

        let mut bed = bed(&advert(), Offer::PinOnly);
        bed.ok(0);
        assert!(bed.fx.cmds.is_empty(), "{:?}", bed.fx.cmds);
        assert!(bed.screen.open.is_some_and(|(f, _)| f == Field::Pin));
        let rows = view::rows(&bed.screen, None);
        assert!(rows.iter().all(|r| r.header.is_none()), "no 'or' header");
    }

    /// The rows a screen opens with are the rows it keeps through its ceremony, whichever it
    /// offers: focus never lands on another row than the one pressed. While the host has not
    /// answered nothing shows or says that a row has focus, and it is back with the answer.
    #[test]
    fn the_rows_hold_still_through_a_ceremony() {
        for (offer, row) in [(Offer::Any, 0), (Offer::PinOnly, 2)] {
            let mut bed = bed(&advert(), offer);
            bed.screen.state_mut().pin = "1234".into();
            bed.settle();
            let before = bed.screen.roles();
            bed.ok(row);
            let on = bed.focus();
            assert!(bed.screen.asked.is_some(), "{offer:?}");
            assert_eq!(bed.screen.roles(), before, "{offer:?}");
            bed.frames(90);
            assert_eq!(bed.spoken(), None);
            assert!(bed.screen.tree().plate_rect().is_none(), "{offer:?}");
            bed.fails("Wrong PIN");
            bed.frames(90);
            assert_eq!(bed.screen.roles(), before, "{offer:?}");
            assert_eq!(bed.focus(), on, "{offer:?}");
            assert!(bed.spoken().is_some() && bed.screen.tree().plate_rect().is_some());
        }
    }

    /// Back on a request that waits on the host's operator takes it back, once, under the
    /// request's own key. Back on an idle screen or over a PIN ceremony sends nothing. Each
    /// Back closes the screen.
    #[test]
    fn back_takes_a_waiting_request_back() {
        let back = |row: Option<usize>| {
            let mut bed = bed(&advert(), Offer::Any);
            bed.screen.state_mut().pin = "1234".into();
            if let Some(row) = row {
                bed.ok(row);
                assert!(bed.screen.asked.is_some());
            }
            let sent = bed.sent();
            bed.pad(MenuEvent::Back);
            assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
            (sent, bed.sent())
        };

        let (sent, cmds) = back(Some(0));
        let Some(ConsoleCmd::RequestAccess { req, .. }) = sent.first() else {
            panic!("{sent:?}");
        };
        assert_eq!(cmds, [ConsoleCmd::CancelPair { req: req.clone() }]);

        assert_eq!(back(None).1, [], "an idle screen");
        let (sent, cmds) = back(Some(3));
        assert!(
            matches!(sent.first(), Some(ConsoleCmd::Pair { .. })),
            "{sent:?}"
        );
        assert_eq!(cmds, [], "a PIN ceremony");
    }

    #[test]
    fn pin_is_digits_only() {
        let mut bed = bed(&host(), Offer::Any);
        bed.ok(0);
        bed.text("12ab34");
        assert_eq!(bed.screen.pin, "1234");
        bed.frames(1);
        let field = bed.with(|s, _, _| s.edit_field()).expect("it is open");
        assert_eq!(field.text, "1234", "for the platform's keyboard");
    }

    /// The reason stands under the rows, and Pair can be asked for again.
    #[test]
    fn failure_lands_in_the_error_line() {
        let mut bed = bed(&host(), Offer::Any);
        bed.screen.state_mut().pin = "1234".into();
        bed.ok(2);
        assert!(!bed.screen.can_pair());
        bed.fails("Wrong PIN");
        assert_eq!(bed.screen.error.as_deref(), Some("Wrong PIN"));
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        assert!(runs.iter().any(|r| r.text == "Wrong PIN"));
        assert!(bed.screen.can_pair());
    }

    /// Every row and the title come from pf-l10n: each reads the pseudo-language.
    #[test]
    fn the_pair_screen_reads_the_pseudo_language() {
        let s = Pair::new(&advert(), "deck", Offer::Any);
        let pseudo = |t: &str| t.starts_with('[') && t.ends_with(']');
        pf_l10n::with_language("en-XA", || {
            for row in view::rows(&s, None) {
                assert!(pseudo(&row.label), "{}", row.label);
                assert!(row.header.is_none_or(pseudo), "{:?}", row.header);
            }
            let title = s.title();
            assert!(pseudo(&title) && title.contains("Tower"), "{title}");
        });
    }

    /// In a quarter of a Deck's screen the keyboard, the PIN's row and the line that says why a
    /// pairing failed all have their room, one over the other.
    #[test]
    fn the_keyboard_fits_a_low_screen() {
        let mut bed = bed(&advert(), Offer::Any);
        (bed.rect, bed.k) = (Rect::from_ltrb(0.0, 79.0, 711.0, 322.0), 0.9);
        bed.fails("Wrong PIN");
        bed.ok(1);
        bed.settle();
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let line = runs.iter().find(|r| r.text == "Wrong PIN").unwrap();
        let slot = bed.screen.tree().field().expect("the PIN is open").rect;
        let (first, last) = (bed.place("key 0 0"), bed.place("key 4 0"));
        assert!(line.y0 >= 79.0 && line.y1 <= slot.top, "{line:?} {slot:?}");
        assert!(slot.bottom <= first.top && last.bottom <= 322.0, "{last:?}");
    }

    /// The rows arrive, a step goes from one to the next, the keyboard takes the line under the rows
    /// up with it and gives it back, and the plate goes while the host has not answered and comes
    /// back with the answer, all by the rules of motion.
    #[test]
    fn pairing_moves_by_the_rules() {
        for (k, reduced, high) in [
            (1.35, false, 640.0),
            (1.0, false, 400.0),
            (1.0, true, 480.0),
        ] {
            let mut bed = bed(&advert(), Offer::Any);
            (bed.k, bed.dt) = (k, DT);
            bed.rect = Rect::from_wh(900.0, high);
            bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
            let mut rules = Rules::new(k, reduced, 0.6);
            // The soft edges blur on the CPU here, and move nothing.
            crate::textprobe::set_bare(true);
            let mut walk = |act: &dyn Fn(&mut Bed)| {
                rules.acted();
                act(&mut bed);
                (0..500).for_each(|_| bed.frame_by(&mut rules));
            };
            // OK on a row would dip the plate at once.
            let pick = |b: &mut Bed, i| _ = b.with(|s, ctx, fx| s.tell(Msg::Pick(i), ctx, fx));
            walk(&|_| {});
            walk(&|b| _ = b.go(Down));
            walk(&|b| pick(b, 1));
            walk(&|b| _ = b.text("1234"));
            walk(&|b| _ = b.pad(MenuEvent::Back));
            (0..2).for_each(|_| walk(&|b| _ = b.go(Down)));
            walk(&|b| pick(b, 3));
            walk(&|b| b.fails("Wrong PIN"));
            walk(&|b| _ = b.go(Up));
            crate::textprobe::set_bare(false);
        }
    }
}
