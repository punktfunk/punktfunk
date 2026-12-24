//! The keyboard and the field's row against the [`TextEntry`] and the [`MenuList`] that they take
//! over from: the same field, typed into the same way.

use super::super::against::timed;
use super::*;
use crate::pointer::Pointer;
use crate::screens::TextEntry;
use crate::theme::Fonts;
use crate::widgets::MenuList;

/// A [`Form`] drawn from the widgets, as a screen of the shell feeds them.
struct Old {
    form: Form,
    /// What OK opens again once the field is closed.
    field: (usize, Typing),
    list: MenuList,
    entry: TextEntry,
}

fn admits(field: usize) -> fn(&str, char) -> bool {
    match field {
        PIN => |_, c| permits(Charset::Digits, c),
        ADDRESS => |_, c| permits(Charset::Hostname, c),
        _ => |_, _| true,
    }
}

impl ScreenView for Old {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        let Some((field, _)) = self.form.open else {
            assert_eq!(ev, MenuEvent::Confirm, "it only opens again");
            self.form.open = Some(self.field);
            return Some(MenuPulse::Confirm);
        };
        let text = &mut self.form.texts[field];
        let (entry, pulse) = self.entry.menu(ev, ctx.device, text, admits(field));
        if entry != Entry::Stay {
            self.form.open = None;
        }
        pulse
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, _: &mut Outbox) -> bool {
        let (field, _) = self.form.open.expect("a pointer comes while it is open");
        let text = &mut self.form.texts[field];
        let entry = self.entry.pointer(p, ctx.device, text, admits(field));
        let entry = entry.flatten();
        if entry.is_some_and(|e| e != Entry::Stay) {
            self.form.open = None;
        }
        entry.is_some()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }

    fn render(
        &mut self,
        canvas: &skia_safe::Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let open = self.form.open.is_some();
        self.entry.seat(open, ctx, dt);
        self.entry.fit_under(rect.top, rect, k);
        let tray = self.entry.reserve(k) as f32;
        let under = Rect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom - tray);
        self.list.lift = self.entry.lift(rect, k);
        let rows = self.form.rows();
        (self.list).render(canvas, ctx.ui, under, &rows, fonts, k, dt, !open);
        self.entry.render(canvas, ctx.ui, fonts, rect, k);
    }

    fn title(&self) -> String {
        "Form".into()
    }
}

/// Both with `field` open.
fn both(field: usize) -> (Testbed<Old>, Fields_) {
    let mut new = open(field);
    let entry = match field {
        PASSWORD => TextEntry::secret(),
        PIN => TextEntry::secret_digits(),
        _ => TextEntry::default(),
    };
    let mut old = Testbed::new(
        Old {
            form: Form {
                open: new.screen.open,
                ..Form::default()
            },
            field: new.screen.open.expect("open"),
            list: MenuList::new(),
            entry,
        },
        &[],
    );
    old.screen.list.cursor = field;
    new.ui = violet();
    old.ui = violet();
    old.frames(90);
    (old, new)
}

/// The same picture at rest, in what a field holds, on every key that a step reaches, with Shift
/// armed, and with the field closed and open again: on its last key, among the symbols, and with Shift
/// still armed. On these screens each key is a whole number of pixels wide: elsewhere the old ones stand
/// between two.
#[test]
fn at_rest_it_draws_what_the_old_keyboard_does() {
    let go = MenuEvent::Move;
    let (ok, delete) = (MenuEvent::Confirm, MenuEvent::Tertiary);
    let again = [MenuEvent::Back, ok];
    let letters = [
        vec![],
        vec![ok, go(Right), ok, ok, delete],
        vec![go(Down), go(Down), go(Down), go(Right), ok],
        vec![go(Up), ok, go(Down), go(Right)],
        vec![go(Right), ok, go(Right), go(Up)],
        [&[go(Left)][..], &again].concat(),
        [&[go(Down), go(Left), go(Left), go(Left), ok][..], &again].concat(),
        vec![go(Up), ok],
    ];
    let symbols = [
        vec![],
        [&[go(Down); 3][..], &[ok], &again].concat(),
        [&[go(Up), go(Right)][..], &again].concat(),
        vec![ok],
    ];
    let digits = [
        vec![],
        vec![ok, go(Right), ok],
        vec![go(Down), go(Down), go(Down), ok, go(Left)],
        [&[go(Up)][..], &again].concat(),
    ];
    // The keys of a low screen are lower, down to half their height.
    for (field, (width, high), script) in [
        (NAME, (393, 844), &letters[..]),
        (NAME, (393, 330), &letters),
        (NAME, (393, 235), &letters),
        (NAME, (493, 844), &symbols),
        (PASSWORD, (393, 844), &letters),
        (PIN, (374, 844), &digits),
    ] {
        for k in [1, 2] {
            let size = (width * k, high * k);
            let all = Rect::from_wh(size.0 as f32, size.1 as f32);
            let (mut old, mut new) = both(field);
            old.surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            new.surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            (old.rect, old.k) = (all, k.into());
            (new.rect, new.k) = (all, k.into());
            let mut was: Option<Shot> = None;
            for (i, acts) in script.iter().enumerate() {
                for ev in acts {
                    let (a, b) = (old.pad(*ev), new.pad(*ev));
                    assert_eq!(a.map(|p| p as u8), b.map(|p| p as u8), "{ev:?} in {i}");
                }
                old.frames(120);
                new.settle();
                assert_eq!(old.screen.form.texts[field], new.screen.texts[field]);
                let (a, b) = (Shot::of(&mut old), Shot::of(&mut new));
                let off = a.off(&b, all);
                assert!(
                    off == 0,
                    "{off} off with field {field} on {size:?} after {i}"
                );
                if let Some(was) = was.replace(b) {
                    assert!(was.off(&a, all) > 50, "step {i} shows");
                }
            }
        }
    }
}

/// The mouse or a finger at each of these points, on a key, on the tray beside one and outside of it:
/// what is taken, what the field holds, whether it is still open and the picture at rest are the same.
#[test]
fn a_pointer_does_what_it_does_on_the_old_keyboard() {
    use PointerKind::{Move, Press, Scroll};
    let all = Rect::from_wh(393.0, 844.0);
    let (mut old, mut new) = both(NAME);
    for bed in [&mut old.rect, &mut new.rect] {
        *bed = all;
    }
    let same = |old: &mut Testbed<Old>, new: &mut Fields_, what: &str| {
        old.frames(120);
        new.settle();
        assert_eq!(
            old.screen.form.texts[NAME], new.screen.texts[NAME],
            "{what}"
        );
        let open = (old.screen.form.open.is_some(), new.screen.open.is_some());
        assert_eq!(open.0, open.1, "{what}");
        let off = Shot::of(old).off(&Shot::of(new), all);
        assert!(off == 0, "{off} off after {what}");
    };
    same(&mut old, &mut new, "it opened");
    let [key, right, low] = ["key 2 4", "key 2 5", "key 3 4"].map(|id| new.place(id));
    let points = [
        ("a key", key.center()),
        (
            "the gap beside it",
            Point::new((key.right + right.left) / 2.0, key.center_y()),
        ),
        (
            "the gap under it",
            Point::new(key.center_x(), (key.bottom + low.top) / 2.0),
        ),
        ("its corner", Point::new(key.right - 0.5, key.bottom - 0.5)),
        ("the edge of the tray", Point::new(24.0, key.center_y())),
        (
            "the row over the tray",
            Point::new(200.0, new.place("key 0 0").top - 40.0),
        ),
        ("a row of the list", Point::new(200.0, 75.0)),
    ];
    for (place, at) in points {
        for kind in [Scroll { up: true }, Scroll { up: false }, Move, Press] {
            let what = format!("{kind:?} on {place}");
            assert_eq!(old.point(at, kind), new.point(at, kind), "{what}");
            same(&mut old, &mut new, &what);
        }
        if new.screen.open.is_none() {
            old.pad(MenuEvent::Confirm);
            new.pad(MenuEvent::Confirm);
            same(&mut old, &mut new, "it opened again");
        }
    }
    assert_eq!(new.holds(NAME).len(), 2, "two of the points are on a key");
}

/// A step from key to key edits nothing and lays nothing out, and a typed character edits the few
/// nodes that show it and lays nothing out. It also prints what a frame takes with the old keyboard
/// and with the new one, in the middle and at most.
#[test]
fn a_step_from_key_to_key_edits_nothing() {
    let (mut old, mut new) = both(NAME);
    new.settle();
    let still = (timed(60, || old.frames(1)), timed(60, || new.frames(1)));
    println!("nothing changes: {:?} and {:?}", still.0, still.1);
    assert_eq!(new.screen.tree().last(), Default::default());
    let step = |i: &mut usize| {
        *i += 1;
        MenuEvent::Move(if *i % 18 < 9 { Right } else { Left })
    };
    let (mut i, mut j, mut work) = (0, 0, Vec::new());
    let stepped = (
        timed(60, || {
            old.pad(step(&mut i));
            old.frames(1);
        }),
        timed(60, || {
            new.pad(step(&mut j));
            new.frames(1);
            work.push(new.screen.tree().last());
        }),
    );
    println!("after a step: {:?} and {:?}", stepped.0, stepped.1);
    assert!(work.iter().all(|w| *w == Default::default()), "{work:?}");
    work.clear();
    let typed = (
        timed(60, || {
            old.pad(MenuEvent::Confirm);
            old.frames(1);
        }),
        timed(60, || {
            new.pad(MenuEvent::Confirm);
            new.frames(1);
            work.push(new.screen.tree().last());
        }),
    );
    println!("after a character: {:?} and {:?}", typed.0, typed.1);
    println!("its work: {:?}", work.last());
    assert!(
        work.iter().all(|w| w.layouts == 0 && w.edits < 8),
        "{work:?}"
    );
    assert_eq!(new.holds(NAME).len(), 60);
}
