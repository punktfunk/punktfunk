//! Pairing with a host, by the PIN that it shows or by a request that its operator approves.
//!
//! The PIN is the field at the right, and Done on its number pad pairs. The name that the host lists
//! this device under is a row at the left, and takes the field's place while it is typed into. A host
//! that advertised its fingerprint also takes a request for access. A host that did not, and one whose
//! identity changed, take the PIN alone.
//!
//! The ceremony runs on the service thread. A success pins the host, and the shell closes the screen.
//!
//! [`Pair`] is the screen's state, and [`Pair::step`] the one place it acts. The shell tells it
//! that a pairing failed ([`Msg::Failed`]). [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow, RequestKey};
use crate::screens::{Admits, Ctx, Focus, Outbox, ScreenState};
use crate::view::kit::{Mark, Typed, Typing};
use crate::view::shell::Title;
use crate::widgets::{permits, Charset, Entry};
use pf_client_core::menu_nav::MenuPulse;

mod view;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Pin,
    Device,
}

/// What takes focus on the screen, from its top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    RequestAccess,
    Field(Field),
    Pair,
}

impl Role {
    /// What it is called in the tree. The PIN has no row: it is the field itself.
    fn id(self) -> String {
        match self {
            Role::Field(Field::Pin) => "field".into(),
            row => format!("{row:?}"),
        }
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
    /// The host's system, for its mark.
    os: String,
    /// The host was found on the network, and this device has not saved it.
    found: bool,
    addr: String,
    port: u16,
    /// Empty for a typed host with no advert, which takes no request.
    fp_hex: String,
    offer: Offer,
    pin: String,
    device: String,
    /// The field at the right: the PIN, or the device's name for as long as it is open.
    shown: Field,
    /// What types into it while it is open.
    open: Option<Typing>,
    /// Set with the command, so that a second A cannot send another one before the service thread
    /// sees it.
    asked: Option<Asked>,
    error: Option<String>,
    /// The ceremony this screen last sent. Another one's phase is not shown here.
    req: Option<RequestKey>,
}

#[derive(Debug)]
pub(crate) enum Msg {
    /// OK on one of [`Pair::roles`].
    Pick(usize),
    /// OK on the field.
    Open,
    Typed(Typed),
    /// The pairing this screen asked for failed, and why. One that succeeds closes the screen.
    Failed(String),
    Back,
}

impl Pair {
    pub(crate) fn new(host: &HostRow, device_name: &str, offer: Offer) -> Pair {
        Pair {
            host_name: host.name.clone(),
            os: host.os.clone(),
            found: !host.saved,
            addr: host.addr.clone(),
            port: host.port,
            fp_hex: host.fp_hex.clone(),
            offer,
            pin: String::new(),
            device: device_name.to_string(),
            shown: Field::Pin,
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

    /// Opens field `f`. What opens it has focus once the drawn keys are gone, and the field itself for
    /// as long as the device's own keyboard types.
    fn open(&mut self, f: Field, ctx: &Ctx, fx: &mut Outbox) {
        let typing = match f {
            Field::Pin => Typing::code(ctx.device),
            Field::Device => Typing::new(ctx.device),
        };
        (self.shown, self.open) = (f, Some(typing));
        let on = if typing.drawn() { f } else { Field::Pin };
        fx.focus = Some(Focus::On(Role::Field(on).id()));
    }

    fn typed(&mut self, typed: Typed, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (f, typing) = (self.shown, self.open?);
        let text = match f {
            Field::Pin => &mut self.pin,
            Field::Device => &mut self.device,
        };
        let returns = typed == Typed::Return;
        let (entry, pulse) = typing.step(typed, text, Self::admits(f), fx);
        if entry != Entry::Stay {
            (self.shown, self.open) = (Field::Pin, None);
            // Return on a hardware keyboard leads on: the next one pairs.
            let on = match returns && f == Field::Pin && self.can_pair() {
                true => Role::Pair,
                false => Role::Field(f),
            };
            fx.focus = Some(Focus::On(on.id()));
        }
        // A PIN that is typed goes to the host.
        if entry == Entry::Done && f == Field::Pin && self.can_pair() {
            self.pick(Role::Pair, ctx, fx);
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
            Msg::Open => {
                self.open(self.shown, ctx, fx);
                Some(MenuPulse::Confirm)
            }
            Msg::Typed(typed) => self.typed(typed, ctx, fx),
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

    /// A host that this device has not paired with has the dashed mark of what is offered.
    fn titled(&self, _: &Ctx) -> Title {
        let found = (self.found).then(|| pf_l10n::client::hosts_section_discovered().into());
        Title {
            mark: Some(Mark::Offered {
                icon: None,
                name: self.host_name.clone(),
                os: self.os.clone(),
            }),
            name: self.title(),
            state: found.into_iter().chain([self.addr.clone()]).collect(),
            online: None,
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(typing) = &self.open {
            let done = match self.shown {
                Field::Pin => pf_l10n::client::pair_action(),
                Field::Device => pf_l10n::common::common_done(),
            };
            return typing.hints(ctx.device, done);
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
    use crate::screens::card_menu::tests::typing_leads_out;
    use crate::screens::{Nav, ScreenView};
    use crate::testbed::Testbed;
    use crate::theme::Frame;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::Rect;
    use MenuDir::{Down, Left, Right, Up};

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
        bed.settle();
        bed
    }

    impl Bed {
        /// A pad's steps to `role`, and OK on it.
        fn ok(&mut self, role: Role) {
            self.frames(1);
            let id = role.id();
            let there = |b: &mut Bed| b.focus().as_deref() == Some(&*id);
            if role == Role::Field(Field::Pin) && !there(self) {
                self.go(Right);
            }
            if !there(self) {
                self.go(Left);
                (0..4).for_each(|_| _ = self.go(Up));
            }
            (0..4).for_each(|_| _ = (!there(self)).then(|| self.go(Down)));
            assert!(there(self), "{role:?}: {:?}", self.focus());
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
        bed.ok(Role::Field(Field::Pin));
        bed.text("1234");
        bed.pad(MenuEvent::Back);
        assert!(bed.sent().is_empty(), "Back keeps the PIN and asks nothing");
        bed.ok(Role::Pair);
        assert!(matches!(
            bed.sent().first(),
            Some(ConsoleCmd::Pair { pin, device_name, .. })
                if pin == "1234" && device_name == "living-room-deck"
        ));
        assert_eq!(bed.screen.asked, Some(Asked::Pin));
        bed.pad(MenuEvent::Confirm);
        assert!(bed.sent().is_empty());
    }

    /// Return on a hardware keyboard closes the field, and the next one pairs.
    #[test]
    fn a_second_return_pairs() {
        let mut bed = bed(&host(), Offer::Any);
        bed.ok(Role::Field(Field::Pin));
        bed.text("1234");
        bed.key(crate::input::Key::Return);
        assert!(bed.sent().is_empty());
        assert_eq!(bed.focus(), Some(Role::Pair.id()));
    }

    /// Done on the number pad pairs, and the device's name types into the same field without that.
    #[test]
    fn done_on_the_pin_pairs() {
        let mut bed = bed(&host(), Offer::Any);
        bed.ok(Role::Field(Field::Device));
        bed.text("-2");
        bed.pad(MenuEvent::Secondary);
        assert!(bed.sent().is_empty());
        assert_eq!(bed.focus(), Some(Role::Field(Field::Device).id()));
        bed.ok(Role::Field(Field::Pin));
        bed.pad(MenuEvent::Secondary);
        assert!(bed.sent().is_empty(), "no PIN, nothing to ask");
        bed.ok(Role::Field(Field::Pin));
        bed.text("1234");
        bed.pad(MenuEvent::Secondary);
        assert!(matches!(
            bed.sent().first(),
            Some(ConsoleCmd::Pair { pin, device_name, .. })
                if pin == "1234" && device_name == "deck-2"
        ));
    }

    #[test]
    fn request_access_pairs_without_connecting() {
        let mut bed = bed(&advert(), Offer::Any);
        assert_eq!(
            bed.screen.roles().len(),
            4,
            "Request Access + PIN + Device + Pair"
        );
        assert_eq!(bed.focus(), Some(Role::RequestAccess.id()));
        bed.ok(Role::RequestAccess);
        assert!(matches!(
            bed.sent().first(),
            Some(ConsoleCmd::RequestAccess { fp_hex, device_name, .. })
                if fp_hex == "abcd" && device_name == "deck"
        ));
        assert!(bed.fx.connect.is_none(), "a request never streams");
        assert!(bed.fx.nav.is_none(), "the screen waits for the answer");
        assert_eq!(bed.screen.asked, Some(Asked::Access));
        // The request carries this device's code, for the host's console to match.
        let code = "4F2A 91C3 07BE D512";
        let note = view::rows(&bed.screen, Some(code)).remove(0).note;
        assert!(note.is_some_and(|n| n.contains(code)));
        assert!(view::rows(&bed.screen, None)[0].note.is_none());
    }

    #[test]
    fn every_stop_shows_the_plate_and_leads_out() {
        let make = || bed(&advert(), Offer::Any);
        typing_leads_out(make, &["RequestAccess", "Field(Device)", "Pair", "field"]);
    }

    #[test]
    fn no_request_access_without_an_advert() {
        let s = Pair::new(&host(), "deck", Offer::Any);
        assert!(!s.can_request());
        assert_eq!(s.roles().len(), 3, "PIN + Device + Pair only");
    }

    /// An advertised host offers both ways, unless its identity changed: then the PIN alone,
    /// which has focus, and OK opens it rather than sending a request.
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
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.cmds.is_empty(), "{:?}", bed.fx.cmds);
        assert!(bed.screen.open.is_some() && bed.screen.shown == Field::Pin);
        let rows = view::rows(&bed.screen, None);
        assert!(rows.iter().all(|r| r.header.is_none()), "no 'or' header");
    }

    /// The rows a screen opens with are the rows it keeps through its ceremony, whichever it
    /// offers: focus never lands on another row than the one pressed. While the host has not
    /// answered nothing shows or says that a row has focus, and it is back with the answer.
    #[test]
    fn the_rows_hold_still_through_a_ceremony() {
        for (offer, row) in [
            (Offer::Any, Role::RequestAccess),
            (Offer::PinOnly, Role::Pair),
        ] {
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
        let back = |row: Option<Role>| {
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

        let (sent, cmds) = back(Some(Role::RequestAccess));
        let Some(ConsoleCmd::RequestAccess { req, .. }) = sent.first() else {
            panic!("{sent:?}");
        };
        assert_eq!(cmds, [ConsoleCmd::CancelPair { req: req.clone() }]);

        assert_eq!(back(None).1, [], "an idle screen");
        let (sent, cmds) = back(Some(Role::Pair));
        assert!(
            matches!(sent.first(), Some(ConsoleCmd::Pair { .. })),
            "{sent:?}"
        );
        assert_eq!(cmds, [], "a PIN ceremony");
    }

    #[test]
    fn pin_is_digits_only() {
        let mut bed = bed(&host(), Offer::Any);
        bed.ok(Role::Field(Field::Pin));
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
        bed.ok(Role::Pair);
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
        bed.settle();
        bed.ok(Role::Field(Field::Pin));
        bed.settle();
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        // The page under the tray has the line too.
        let line = runs.iter().rfind(|r| r.text == "Wrong PIN").unwrap();
        let slot = bed.screen.tree().field().expect("the PIN is open").rect;
        let (first, last) = (bed.place("key 0 0"), bed.place("key 3 0"));
        assert!(line.y0 >= 79.0 && line.y1 <= slot.top, "{line:?} {slot:?}");
        assert!(slot.bottom <= first.top && last.bottom <= 322.0, "{last:?}");
    }

    /// The rows arrive, a step goes from one to the next, the keyboard takes the line under the rows
    /// up with it and gives it back, and the plate goes while the host has not answered and comes
    /// back with the answer, all by the rules of motion.
    #[test]
    fn pairing_moves_by_the_rules() {
        for (k, reduced, room) in [
            (1.35, false, (900.0, 640.0)),
            (1.0, false, (900.0, 400.0)),
            (1.0, true, (900.0, 480.0)),
            // Wide: the keys stand beside the rows.
            (1.0, false, (1280.0, 700.0)),
        ] {
            let mut bed = bed(&advert(), Offer::Any);
            (bed.k, bed.dt) = (k, DT);
            bed.rect = Rect::from_size(room);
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
            walk(&|b| pick(b, 2));
            walk(&|b| _ = b.pad(MenuEvent::Back));
            crate::textprobe::set_bare(false);
        }
    }
}
