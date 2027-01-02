//! Text fields on a screen of their own, typed into with a pad, a pointer, a keyboard of the
//! platform and an input method.

use super::*;
use crate::input::Key as Hard;
use crate::platform::Platform;
use crate::screens::Focus;
use crate::theme::Type;
use crate::view::kit::{Keyboard, Typed, Typing};
use crate::widgets::{key_rows, permits, Charset, Does, Entry, Key, Layer, RowButton};

#[derive(Debug)]
enum Msg {
    Pick(usize),
    Typed(Typed),
}

/// Rows over a button, each a text field: a name, a password, a PIN and an address. `before` more
/// rows stand over them, and over all a line that says what they are for.
#[derive(Default)]
struct Form {
    texts: [Zeroizing<String>; 4],
    open: Option<(usize, Typing)>,
    before: usize,
    line: bool,
    /// The open field's row has no caret.
    bare: bool,
    buttons: Vec<RowButton>,
    saved: usize,
}

const NAME: usize = 0;
const PASSWORD: usize = 1;
const PIN: usize = 2;
const ADDRESS: usize = 3;
const IDS: [&str; 5] = ["name", "password", "pin", "address", "save"];

impl Form {
    fn rows(&self) -> Vec<RowSpec> {
        let before = (0..self.before).map(|i| RowSpec::action(format!("Row {i}"), true));
        let field = |(i, text): (usize, &Zeroizing<String>)| {
            let shown = match i {
                PASSWORD | PIN => "•".repeat(text.chars().count()),
                _ => text.to_string(),
            };
            RowSpec {
                id: Some(IDS[i].into()),
                caret: !self.bare && self.open.is_some_and(|(open, _)| open == i),
                ..RowSpec::field(["Name", "Password", "PIN", "Address"][i], shown, "Empty")
            }
        };
        let save = RowSpec {
            id: Some("save".into()),
            ..RowSpec::action("Save", true)
        };
        let fields = self.texts.iter().enumerate().map(field);
        before.chain(fields).chain([save]).collect()
    }
}

impl ScreenState for Form {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Pick(i) => match i.checked_sub(self.before)? {
                PASSWORD => self.open = Some((PASSWORD, Typing::secret())),
                PIN => self.open = Some((PIN, Typing::pin())),
                i @ (NAME | ADDRESS) => self.open = Some((i, Typing::new(ctx.device))),
                _ => self.saved += 1,
            },
            Msg::Typed(typed) => {
                let (i, typing) = self.open.as_mut()?;
                let charset = [
                    Charset::Free,
                    Charset::Free,
                    Charset::Digits,
                    Charset::Hostname,
                ][*i];
                let admits = |_: &str, c: char| permits(charset, c);
                let on = typed == Typed::Return;
                let (entry, pulse) = typing.step(typed, &mut self.texts[*i], admits, fx);
                if entry != Entry::Stay {
                    self.open = None;
                }
                if entry == Entry::Done || on {
                    fx.focus = Some(Focus::On("save".into()));
                }
                return pulse;
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Form".into()
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        match &self.open {
            Some((_, typing)) => typing.hints(ctx.device, "Save"),
            None => vec![Hint::new(HintKey::Confirm, "Pick")],
        }
    }
}

#[component]
fn Fields(
    rows: Vec<RowSpec>,
    typing: Option<Typing>,
    line: bool,
    buttons: Vec<RowButton>,
) -> Element {
    rsx! {
        if line {
            column { yields: true,
                text { style: Type::CAPTION, "What this device is called" }
                column { height: 20.0, yields: true }
            }
        }
        List {
            rows: rows.clone(),
            typing,
            onpick: |i| send(Msg::Pick(i)),
            ontyped: |typed| send(Msg::Typed(typed)),
        }
        Keyboard { rows, typing, buttons, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

impl Drawn for Form {
    type Props = FieldsProps;
    const COMPONENT: fn(FieldsProps) -> Element = Fields;

    fn props(&self, _: &Ctx) -> FieldsProps {
        FieldsProps {
            rows: self.rows(),
            typing: self.open.map(|(_, typing)| typing),
            line: self.line,
            buttons: self.buttons.clone(),
        }
    }
}

type Fields_ = Testbed<Hosted<Form>>;

fn form(before: usize) -> Fields_ {
    let form = Form {
        before,
        ..Form::default()
    };
    let mut bed = Testbed::new(Hosted::of(form), &[]);
    bed.settle();
    bed
}

/// On a screen too low for the whole keyboard under the screen's line, the line goes first and the
/// keys shrink only by what is still missing: the open field stands at the top. Where the air under
/// the line is all that has no room, the line stays, and so it does where all of it fits, and the
/// keys keep their height. Once the field closes, the line is back.
#[test]
fn the_line_gives_way_before_the_keys_shrink() {
    // The Deck's quartered side: 270 high under the title.
    let low = (Rect::from_ltrb(0.0, 79.0, 711.0, 322.0), 0.9);
    let high = (Rect::from_ltrb(0.0, 88.0, 1280.0, 714.0), 1.0);
    // The keyboard with its field, and 25 more.
    let tight = |tall: f32| (Rect::from_ltrb(0.0, 88.0, 1280.0, 88.0 + tall + 25.0), 1.0);
    for (field, key, tall, full) in [
        (NAME, "key 1 0", 344.0, 46.0),
        (PIN, "key 0 0", 338.0, 56.0),
    ] {
        let rooms = [low, tight(tall), high].map(|(rect, k)| {
            let mut bed = form(0);
            bed.screen.state_mut().line = true;
            (bed.rect, bed.k) = (rect, k);
            bed.settle();
            let line = |bed: &mut Fields_| {
                // The walk ends with what the screen holds first.
                let mut all = bed.screen.tree().stand().into_iter();
                all.rfind(|n| n.1.is_empty()).expect("the line").3
            };
            assert_eq!(line(&mut bed), 1.0);
            (0..field).for_each(|_| _ = bed.go(Down));
            bed.ok();
            bed.settle();
            let shows = line(&mut bed);
            let slot = bed.screen.tree().field().expect("a field is open").rect.top;
            let key = f64::from(bed.place(key).height()) / k;
            bed.pad(MenuEvent::Back);
            bed.settle();
            assert_eq!(line(&mut bed), 1.0);
            (shows, f64::from(slot - rect.top) / k, key)
        });
        let [(gone, air, small), (tight, above, still), (stays, _, whole)] = rooms;
        assert_eq!((gone, tight, stays), (0.0, 1.0, 1.0));
        assert!(above > 30.0 && above < 45.0 && still == whole, "{above}");
        assert!(
            (air - 12.0).abs() < 1.0,
            "the field takes all the room: {air}"
        );
        assert!(small < whole && whole == full, "{small} {whole}");
    }
}

/// A row can set the digits of its field apart. The platform's keyboard gets what the field holds.
#[test]
fn a_field_of_digits_holds_no_space() {
    let typing = Typing::digits(&crate::screens::Device::test());
    let held = |shown: &str| {
        typing
            .input(&RowSpec::field("PIN", shown.into(), "Empty"))
            .text
    };
    assert_eq!(held("1 2 3 4").as_deref(), Some("1234"));
    assert_eq!(held("").as_deref(), Some(""));
}

/// Left and right mean nothing on a row of a form. They give no pulse, and nothing moves.
#[test]
fn a_form_ignores_a_step_sideways() {
    let mut bed = form(1);
    for row in ["#0", "name", "password", "pin", "address", "save"] {
        assert_eq!(bed.focus().as_deref(), Some(row));
        let shot = Shot::of(&mut bed);
        for dir in [Left, Right] {
            assert!(bed.go(dir).is_none(), "{dir:?} on {row}");
            for _ in 0..4 {
                assert!(Shot::of(&mut bed).same(&shot, bed.rect), "{dir:?} on {row}");
            }
        }
        assert_eq!(bed.focus().as_deref(), Some(row));
        bed.go(Down);
        bed.settle();
    }
    assert!(bed.screen.open.is_none() && bed.screen.saved == 0);
}

/// The form with this field open and its keyboard up.
fn open(field: usize) -> Fields_ {
    let mut bed = form(0);
    for _ in 0..field {
        bed.go(Down);
    }
    bed.pad(MenuEvent::Confirm);
    bed.settle();
    bed
}

impl Fields_ {
    fn holds(&self, field: usize) -> &str {
        &self.screen.texts[field]
    }

    /// The pad goes from key to key until focus is on the one in this place.
    fn to(&mut self, row: usize, col: usize) {
        let at = |bed: &mut Fields_| {
            let id = bed.focus().expect("on a key");
            let mut at = id.split(' ').skip(1).map(|n| n.parse::<usize>().unwrap());
            (at.next().unwrap(), at.next().unwrap())
        };
        while at(self).0 != row {
            let dir = if at(self).0 < row { Down } else { Up };
            assert!(is_move(self.go(dir)), "{dir:?} to {row}");
        }
        while at(self).1 != col {
            let dir = if at(self).1 < col { Right } else { Left };
            assert!(is_move(self.go(dir)), "{dir:?} to {col}");
        }
    }

    fn ok(&mut self) -> Option<MenuPulse> {
        self.pad(MenuEvent::Confirm)
    }
}

fn confirmed(pulse: Option<MenuPulse>) -> bool {
    matches!(pulse, Some(MenuPulse::Confirm))
}

fn struck(pulse: Option<MenuPulse>) -> bool {
    matches!(pulse, Some(MenuPulse::Key))
}

fn left(pulse: Option<MenuPulse>) -> bool {
    matches!(pulse, Some(MenuPulse::Back))
}

/// OK on a field opens it with focus on q. OK types, and is refused where the field takes no more
/// of it. X deletes. Y and the Done key are done and Back closes: focus goes where the screen says,
/// or back to the field.
#[test]
fn an_open_field_takes_ok_delete_done_and_back() {
    let mut bed = open(NAME);
    assert_eq!(bed.focus().as_deref(), Some("key 1 0"));
    let refuses = |bed: &mut Fields_| refused(bed.pad(MenuEvent::Tertiary));
    assert!(refuses(&mut bed), "nothing to delete");
    assert!(struck(bed.ok()) && struck(bed.ok()));
    assert_eq!(bed.holds(NAME), "qq");
    assert!(struck(bed.pad(MenuEvent::Tertiary)));
    assert_eq!(bed.holds(NAME), "q");
    for ev in [MenuEvent::Menu, MenuEvent::JumpForward, MenuEvent::JumpBack] {
        assert!(bed.pad(ev).is_none(), "{ev:?} is for nobody");
    }
    assert!(left(bed.pad(MenuEvent::Back)));
    assert!(bed.screen.open.is_none() && bed.fx.nav.is_none());
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("name"));
    let hint = [HintKey::Confirm];
    assert_eq!(bed.hints(), hint);

    bed.ok();
    let hints = [HintKey::Confirm, HintKey::Tertiary, HintKey::Back];
    assert_eq!(bed.hints(), hints);
    assert!(confirmed(bed.pad(MenuEvent::Secondary)));
    assert_eq!(bed.focus().as_deref(), Some("save"));
    bed.go(Up);
    bed.ok();
    assert!(struck(bed.ok()));
    assert_eq!(bed.holds(ADDRESS), "q");
    bed.to(4, 3);
    assert!(refused(bed.ok()), "no space in an address");
    bed.to(4, 5);
    assert!(confirmed(bed.ok()));
    assert_eq!((bed.holds(ADDRESS), bed.screen.open), ("q", None));
}

/// Where the device's own keyboard types, the console draws none and no plate. OK is done, Back
/// closes, a direction does nothing, and the rows still take a pointer. A password has the console's
/// keyboard all the same.
#[test]
fn the_devices_own_keyboard_has_the_field_in_its_row() {
    let mut bed = form(0);
    bed.device.system_keyboard = true;
    bed.device.platform = Platform::Apple;
    bed.ok();
    bed.settle();
    assert_eq!(
        bed.screen.tree().focused().map(|f| f.0).as_deref(),
        Some("name")
    );
    assert!(bed.screen.tree().rect("key 1 0").is_none());
    assert!(
        bed.screen.tree().plate_rect().is_none(),
        "who types is not here"
    );
    assert_eq!(bed.spoken(), None, "nor who says it");
    assert_eq!(bed.hints(), [HintKey::Confirm, HintKey::Back]);
    bed.device.platform = Platform::Desktop;
    assert_eq!(bed.hints()[0], HintKey::Key("STEAM + X"), "on a Steam Deck");
    {
        let tree = bed.screen.tree();
        let field = tree.field().expect("open");
        assert_eq!(field.rect, Rect::from_xywh(330.0, 0.0, 620.0, 50.0));
        assert!(field.caret.is_some() && field.input.system);
    }
    for ev in [MenuEvent::Move(Down), MenuEvent::Tertiary, MenuEvent::Menu] {
        assert!(bed.pad(ev).is_none());
    }
    assert!(bed.text("Desk") && bed.key(Hard::Backspace));
    assert_eq!(bed.holds(NAME), "Des");
    assert!(left(bed.pad(MenuEvent::Back)) && bed.fx.nav.is_none());
    bed.settle();
    assert!(bed.screen.open.is_none() && bed.screen.tree().plate_rect().is_some());
    assert_eq!(bed.spoken().as_deref(), Some("Name, Des"));

    bed.ok();
    assert!(confirmed(bed.ok()), "OK is done");
    assert_eq!(bed.focus().as_deref(), Some("save"));
    let address = bed.place("address").center();
    assert!(bed.point(address, PointerKind::Press));
    assert_eq!(bed.screen.open.map(|o| o.0), Some(ADDRESS));
    bed.pad(MenuEvent::Back);
    bed.frames(1);
    let password = bed.place("password").center();
    bed.point(password, PointerKind::Press);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("key 1 0"));
}

/// A keyboard of the platform types into the open field though focus is on a key: one letter at a
/// time through the field's own rule, a full-width digit as its plain twin. Backspace deletes, and
/// Return and Escape close onto the row that saves, where Back closes onto the field.
#[test]
fn a_hardware_keyboard_types_into_the_open_field() {
    let mut bed = open(PIN);
    assert!(bed.text("１２a３"));
    assert_eq!(bed.holds(PIN), "123");
    assert!(bed.key(Hard::Backspace) && !bed.key(Hard::Left) && !bed.key(Hard::Tab));
    assert_eq!(bed.holds(PIN), "12");
    assert!(bed.key(Hard::Return));
    assert!(bed.screen.open.is_none());
    assert_eq!(bed.focus().as_deref(), Some("save"));
    assert!(
        !bed.text("4") && !bed.key(Hard::Backspace),
        "no field is open"
    );
    assert_eq!(bed.holds(PIN), "12");

    let mut bed = open(NAME);
    assert!(bed.text("ＰＣ１ ü") && bed.key(Hard::Escape));
    assert_eq!(bed.holds(NAME), "ＰＣ１ ü", "a name keeps the full width");
    assert!(bed.fx.nav.is_none() && bed.screen.open.is_none());
    assert_eq!(bed.focus().as_deref(), Some("save"));
}

/// The shell learns what the field is called and holds and where its row and its caret are drawn,
/// also on their way. Of a secret it learns that it is one. Composing text stands in the row, before
/// the caret, and leaves no trace in the field until it is typed.
#[test]
fn the_shell_learns_what_is_open_and_where() {
    let mut bed = open(NAME);
    bed.text("Des");
    bed.frames(1);
    let asks = |bed: &mut Fields_| bed.with(|s, _, _| s.edit_field()).expect("open");
    let field = asks(&mut bed);
    assert_eq!((&*field.label, &*field.text), ("Name", "Des"));
    assert!(!field.secure && !field.digits);
    let place = |bed: &mut Fields_| {
        let tree = bed.screen.tree();
        let field = tree.field().expect("open");
        (field.rect, field.rect.left + field.caret.expect("drawn"))
    };
    let (row, caret) = place(&mut bed);
    assert_eq!(
        row,
        Rect::from_xywh(339.0, 468.0, 602.0, 50.0),
        "over the keys, as wide as their tray"
    );
    let plain = Shot::of(&mut bed);
    bed.ui.preedit = "k".into();
    let composing = Shot::of(&mut bed);
    assert!(!plain.same(&composing, row) && bed.holds(NAME) == "Des");
    assert_eq!(place(&mut bed), (row, caret), "the words end at the caret");
    let on = bed.ui.caret.get().expect("drawn");
    assert_eq!(
        (on.0, on.0.left + on.1),
        (row, caret),
        "as the platform is told"
    );
    bed.ui.preedit.clear();
    assert!(Shot::of(&mut bed).same(&plain, row));

    let mut bed = form(0);
    bed.ok();
    bed.frames(8);
    let on_its_way = place(&mut bed).0;
    assert!(
        on_its_way.top > 60.0 && on_its_way.top < 460.0,
        "{on_its_way:?}"
    );

    for (field, digits) in [(PASSWORD, false), (PIN, true)] {
        let mut bed = open(field);
        assert!(bed.text("12"));
        let asked = asks(&mut bed);
        assert_eq!((&*asked.text, asked.digits), ("", digits));
        assert!(asked.secure && bed.holds(field) == "12");
        let hears = |s: &mut Hosted<Form>, ctx: &mut Ctx, fx: &mut Outbox| {
            s.raw(crate::screens::Raw::Preedit("x"), ctx, fx)
        };
        assert!(!bed.with(hears), "a secret hears of no composing text");
    }
    let mut bed = form(0);
    let digits = Typing::digits(&bed.device);
    bed.screen.state_mut().open = Some((ADDRESS, digits));
    bed.frames(1);
    let asked = asks(&mut bed);
    assert!(asked.digits && !asked.secure);
}

/// Under Reduce Motion the keyboard and the field's row stand in place on the frame a field opens,
/// and are gone on the frame it closes.
#[test]
fn under_reduce_motion_the_keyboard_is_there_at_once() {
    let mut bed = open(NAME);
    let there = (
        bed.place("key 1 0"),
        bed.screen.tree().field().unwrap().rect,
    );
    let shot = Shot::of(&mut bed);
    let mut bed = form(0);
    bed.ui = Frame::new(bed.ui.ink, true, false, 0.0);
    let closed = Shot::of(&mut bed);
    bed.ok();
    bed.frames(1);
    let now = (
        bed.place("key 1 0"),
        bed.screen.tree().field().unwrap().rect,
    );
    assert_eq!(now, there);
    bed.settle();
    assert!(Shot::of(&mut bed).same(&shot, bed.rect));
    bed.pad(MenuEvent::Back);
    bed.frames(1);
    assert!(bed.screen.tree().rect("key 1 0").is_none());
    bed.settle();
    assert!(Shot::of(&mut bed).same(&closed, bed.rect));
}

/// Every printable character is typed from a pad alone: the layer key swaps the keys and keeps
/// focus, and Shift goes before a capital.
#[test]
fn the_pad_types_every_printable_ascii_character() {
    let all: String = (0x20u8..=0x7e).map(char::from).collect();
    let mut bed = open(NAME);
    let mut layer = Layer::Letters;
    for ch in all.chars() {
        let (key, shift) = match ch {
            ' ' => (Key::Space, false),
            _ => (Key::Char(ch.to_ascii_lowercase()), ch.is_ascii_uppercase()),
        };
        let place = |layer: Layer| {
            let rows = key_rows(layer, false).iter().enumerate();
            let mut keys = rows.flat_map(|(r, row)| row.iter().enumerate().map(move |k| (r, k)));
            keys.find_map(|(r, (c, k))| (*k == key).then_some((r, c)))
        };
        let there = place(layer).or_else(|| {
            bed.to(4, 0);
            assert!(struck(bed.ok()));
            assert_eq!(bed.focus().as_deref(), Some("key 4 0"), "focus stays put");
            bed.frames(1);
            layer = match layer {
                Layer::Letters => Layer::Symbols,
                _ => Layer::Letters,
            };
            place(layer)
        });
        if shift {
            bed.to(4, 2);
            assert!(struck(bed.ok()));
        }
        let (row, col) = there.unwrap_or_else(|| panic!("no key types {ch:?}"));
        bed.to(row, col);
        assert!(struck(bed.ok()), "{ch:?}");
    }
    assert_eq!(bed.holds(NAME), all);
}

/// Shift arms one capital, which the next key spends. A second press locks it until a third. The
/// letters show it, and Shift shows which of the two it is.
#[test]
fn shift_types_one_capital() {
    let mut bed = open(NAME);
    let q = bed.place("key 1 0");
    bed.go(Down);
    bed.settle();
    let small = Shot::of(&mut bed);
    bed.to(4, 2);
    bed.ok();
    bed.to(2, 0);
    bed.settle();
    let armed = Shot::of(&mut bed);
    assert!(!armed.same(&small, q), "a capital on the key");
    bed.ok();
    bed.ok();
    bed.settle();
    assert!(Shot::of(&mut bed).same(&small, q));
    bed.to(4, 2);
    bed.ok();
    bed.ok();
    bed.to(2, 0);
    bed.settle();
    let (locked, shift) = (Shot::of(&mut bed), bed.place("key 4 2"));
    assert!(locked.same(&armed, q) && !locked.same(&armed, shift));
    bed.ok();
    bed.ok();
    bed.to(4, 2);
    bed.ok();
    bed.to(2, 0);
    bed.ok();
    assert_eq!(bed.holds(NAME), "AaAAa");
    bed.to(4, 2);
    bed.ok();
    bed.to(0, 6);
    bed.ok();
    assert_eq!(bed.holds(NAME), "AaAAa7", "a digit has no capital");
}

/// An accented letter is two presses, and the plain letters are back after it. Focus stays on the key
/// in its place, or goes to the last of its row where that one is shorter.
#[test]
fn an_accent_types_one_letter_and_the_plain_ones_are_back() {
    let mut bed = open(NAME);
    let accents = |bed: &mut Fields_| {
        bed.to(4, 1);
        assert!(struck(bed.ok()));
        assert_eq!(bed.focus().as_deref(), Some("key 4 1"), "focus stays put");
        bed.frames(1);
    };
    accents(&mut bed);
    bed.to(2, 6);
    assert!(struck(bed.ok()));
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("key 2 6"));
    assert!(struck(bed.ok()));
    assert_eq!(bed.holds(NAME), "òj");
    accents(&mut bed);
    bed.to(1, 10);
    assert!(struck(bed.ok()));
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("key 1 9"));
    bed.ok();
    assert_eq!(bed.holds(NAME), "òjêp");
    accents(&mut bed);
    accents(&mut bed);
    bed.to(1, 0);
    bed.ok();
    assert_eq!(bed.holds(NAME), "òjêpq", "a second press takes them away");
}

/// A step up or down goes to the key over or under the middle of the one it leaves, however long the
/// two rows are, and an edge refuses.
#[test]
fn a_step_keeps_its_place_along_the_row() {
    let mut bed = open(NAME);
    assert!(refused(bed.go(Left)));
    bed.to(0, 9);
    assert!(refused(bed.go(Up)) && refused(bed.go(Right)));
    (0..4).for_each(|_| _ = bed.go(Down));
    assert_eq!(bed.focus().as_deref(), Some("key 4 5"), "down to Done");
    assert!(refused(bed.go(Down)) && refused(bed.go(Right)));
    bed.go(Up);
    assert_eq!(
        bed.focus().as_deref(),
        Some("key 3 9"),
        "up to the last letter"
    );
    bed.to(4, 0);
    bed.ok();
    // The symbols' third and fourth row are a key longer than the two over them.
    for (row, col, down) in [(1, 9, "key 2 10"), (1, 4, "key 2 4"), (3, 5, "key 4 2")] {
        bed.to(row, col);
        bed.go(Down);
        assert_eq!(bed.focus().as_deref(), Some(down));
    }
    bed.to(1, 9);
    bed.settle();
    assert!(
        refused(bed.go(Right)),
        "a longer row under it is no way right"
    );
}

/// A step from key to key edits nothing and lays nothing out. A typed character edits the few nodes
/// that show it and lays nothing out.
#[test]
fn a_step_from_key_to_key_edits_nothing() {
    let mut bed = open(NAME);
    let work = |bed: &mut Fields_, ev: MenuEvent| {
        bed.pad(ev);
        bed.frames(1);
        bed.screen.tree().last()
    };
    for i in 1..60 {
        let dir = if i % 18 < 9 { Right } else { Left };
        let work = work(&mut bed, MenuEvent::Move(dir));
        assert_eq!(work, Default::default(), "step {i}");
    }
    for i in 1..60 {
        let work = work(&mut bed, MenuEvent::Confirm);
        assert!(work.layouts == 0 && work.edits < 8, "{work:?}");
        assert_eq!(bed.holds(NAME).len(), i);
    }
}

/// A PIN is typed on a pad of digits, with Delete and Done, which opens on 1.
#[test]
fn a_pin_has_a_pad_of_digits() {
    let mut bed = open(PIN);
    assert_eq!(bed.focus().as_deref(), Some("key 0 0"));
    bed.ok();
    (0..3).for_each(|_| _ = bed.go(Down));
    bed.ok();
    assert_eq!(bed.holds(PIN), "", "Delete is under 7");
    bed.go(Right);
    bed.ok();
    assert_eq!(bed.holds(PIN), "0");
    bed.go(Right);
    assert!(refused(bed.go(Right)) && refused(bed.go(Down)));
    let high = bed.place("key 3 0").bottom - bed.place("key 0 0").top;
    assert_eq!(high, 4.0 * 56.0 + 3.0 * 8.0);
    assert!(confirmed(bed.ok()) && bed.screen.open.is_none());
}

/// A press types the key under it. One between two keys types nothing, and one outside of the tray
/// closes the field, though a row or a button lies there.
#[test]
fn a_press_outside_of_the_keyboard_closes_the_field() {
    let mut bed = open(NAME);
    let (q, w) = (bed.place("key 1 0"), bed.place("key 1 1"));
    assert!(bed.point(w.center(), PointerKind::Press));
    assert_eq!(bed.holds(NAME), "w");
    assert_eq!(bed.focus().as_deref(), Some("key 1 1"));
    let between = Point::new((q.right + w.left) / 2.0, q.top - 3.0);
    let pad = Point::new(q.left - 4.0, bed.rect.bottom - 4.0);
    for at in [between, pad] {
        assert!(bed.point(at, PointerKind::Press), "it is on the keyboard");
        assert!(bed.holds(NAME) == "w" && bed.screen.open.is_some());
    }
    let save = Point::new(640.0, 265.0);
    assert!(
        !bed.point(save, PointerKind::Move),
        "a hover there is nobody's"
    );
    assert!(bed.point(save, PointerKind::Press));
    assert_eq!((bed.screen.open, bed.screen.saved), (None, 0));
    assert_eq!(bed.holds(NAME), "w");
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("name"));
    assert!(bed.point(save, PointerKind::Press) && bed.screen.saved == 1);
}

/// Where no row has the caret the keyboard is its keys alone, where they stand under a field too.
#[test]
fn without_a_field_it_is_the_keys_alone() {
    let mut bed = open(NAME);
    bed.settle();
    let mut keys = |bare: bool| {
        bed.screen.state_mut().bare = bare;
        bed.settle();
        let mut all = bed.screen.tree().stand();
        all.retain(|n| n.1.starts_with("key "));
        let rows = bed.screen.tree().stand().len() - all.len();
        let keys: Vec<_> = all.into_iter().map(|n| (n.1, n.2)).collect();
        (keys, rows)
    };
    let (under, with) = keys(false);
    let (alone, without) = keys(true);
    assert_eq!((alone.len(), without), (46, with - 1));
    assert_eq!(alone, under);
}

/// The keyboard row is for the host of a stream: a field shows none on any page, nor does a PIN.
#[test]
fn a_field_never_shows_the_keyboard_row() {
    for (field, pages) in [(NAME, 3), (PIN, 1)] {
        let mut bed = open(field);
        let high = |bed: &mut Fields_| bed.place("key 0 0").top;
        let was = high(&mut bed);
        bed.screen.state_mut().buttons = vec![RowButton {
            does: Does::Key(Key::Named("f5")),
            name: "F5".into(),
            sign: None,
            off: false,
            armed: false,
        }];
        for _ in 0..pages {
            bed.settle();
            assert!(bed.screen.tree().rect("button 0").is_none());
            assert_eq!(high(&mut bed), was);
            if pages > 1 {
                bed.to(4, 0);
                bed.ok();
            }
        }
    }
}

/// The row leaves its cell for the place over the keys and goes back there, the tray comes from
/// under the screen, the list's end goes with it, and the plate goes from the row to the key and
/// back, all by the rules of motion.
#[test]
fn the_keyboard_comes_and_goes_by_the_rules() {
    // In the low room the line gives way, and the list goes to where it was.
    for (k, reduced, high) in [
        (1.35, false, 780.0),
        (1.0, false, 330.0),
        (1.0, true, 780.0),
    ] {
        let mut bed = form(12);
        bed.screen.state_mut().line = true;
        (bed.k, bed.dt) = (k, DT);
        bed.rect = Rect::from_wh(1000.0, high);
        bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
        let mut rules = Rules::new(k, reduced, 0.5);
        crate::textprobe::set_bare(true);
        // Without an event the field opens. An OK on its row would dip the plate at once.
        let mut walk = |bed: &mut Fields_, ev: Option<MenuEvent>, n: usize| {
            rules.acted();
            match ev {
                Some(ev) => _ = bed.pad(ev),
                None => bed.screen.state_mut().open = Some((PIN, Typing::secret())),
            }
            (0..n).for_each(|_| bed.frame_by(&mut rules));
        };
        for _ in 0..14 {
            bed.go(Down);
        }
        bed.settle();
        walk(&mut bed, None, 500);
        for dir in [Right, Down, Left] {
            walk(&mut bed, Some(MenuEvent::Move(dir)), 50);
        }
        walk(&mut bed, Some(MenuEvent::Back), 100);
        walk(&mut bed, None, 100);
        walk(&mut bed, Some(MenuEvent::Back), 800);
        crate::textprobe::set_bare(false);
        assert!(!bed.screen.tree().animating());
    }
}
