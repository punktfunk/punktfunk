//! The keyboard and the field's row against the [`TextEntry`] and the [`MenuList`] that they take
//! over from: the same field, typed into the same way.

use super::*;
use crate::screens::TextEntry;
use crate::theme::Fonts;
use crate::widgets::MenuList;

/// A [`Form`] drawn from the widgets, as a screen of the shell feeds them.
struct Old {
    form: Form,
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
        let (field, _) = self.form.open?;
        let text = &mut self.form.texts[field];
        self.entry.menu(ev, ctx.device, text, admits(field)).1
    }

    fn pointer(&mut self, _: crate::pointer::Pointer, _: &mut Ctx, _: &mut Outbox) -> bool {
        false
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

/// The same picture at rest, in what a field holds, on every key that a step reaches and with Shift
/// armed. On these screens each key is a whole number of pixels wide: elsewhere the old ones stand
/// between two.
#[test]
fn at_rest_it_draws_what_the_old_keyboard_does() {
    let go = MenuEvent::Move;
    let (ok, delete) = (MenuEvent::Confirm, MenuEvent::Tertiary);
    let letters = [
        vec![],
        vec![ok, go(Right), ok, ok, delete],
        vec![go(Down), go(Down), go(Down), go(Right), ok],
        vec![go(Up), ok, go(Down), go(Right)],
        vec![go(Right), ok, go(Right), go(Up)],
    ];
    let digits = [
        vec![],
        vec![ok, go(Right), ok],
        vec![go(Down), go(Down), go(Down), ok, go(Left)],
    ];
    // The keys of a low screen are lower, down to half their height.
    for (field, (width, high), script) in [
        (NAME, (393, 844), &letters[..]),
        (NAME, (393, 330), &letters),
        (NAME, (393, 235), &letters),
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
                    assert!(was.off(&a, all) > 50, "a step shows");
                }
            }
        }
    }
}
