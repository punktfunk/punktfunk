//! What every state of the page keeps: a plate on what has focus, a way out, a legend that names what
//! the keys do, and a column that holds its words in every language.

use super::*;
use crate::glyphs::HintKey;

/// The page in each of its states, each with a name.
fn states() -> Vec<(&'static str, Bed)> {
    let of = |platform, pads: &[PadInfo]| pairing(platform, Pairs::Here, pads);
    let searching = |found_ids: usize| {
        let mut b = of(Platform::Desktop, &eight()[..2]);
        b.reports(|b| {
            b.adapter = BtAdapter::Searching;
            b.found = (0..found_ids)
                .map(|i| found(&format!("f{i}"), &format!("Pad {i}")))
                .collect();
        });
        b.drive(&[MenuEvent::JumpForward, OK]);
        b
    };
    let adapter = |adapter| {
        let mut b = of(Platform::Desktop, &[]);
        b.adapter(adapter);
        b.drive(&[OK]);
        b
    };
    let split = {
        let (pads, split) = four_sides();
        let mut b = of(Platform::Android, &pads);
        b.split = Some(split);
        b
    };
    vec![
        ("no controller", of(Platform::Android, &[])),
        ("one", of(Platform::Desktop, &eight()[..1])),
        ("one with no row", of(Platform::Web, &eight()[..1])),
        ("eight", of(Platform::Android, &eight())),
        ("a split screen", split),
        ("a search", searching(0)),
        ("a search with one", searching(1)),
        ("a search with a dozen", searching(12)),
        ("Bluetooth off", adapter(BtAdapter::Off)),
        ("no adapter", adapter(BtAdapter::NoAdapter)),
        ("Bluetooth blocked", adapter(BtAdapter::Blocked)),
    ]
}

/// Eight controllers, all with every row, one of them resting.
fn eight() -> Vec<PadInfo> {
    (1..=8)
        .map(|n| PadInfo {
            id: n.to_string(),
            number: (n < 8).then_some(n),
            link: PadLink::Bluetooth,
            ..pad(&format!("Mara's controller {n}"), true)
        })
        .collect()
}

/// Every place of the page, by a walk through all of its columns.
///
/// It takes long steps of time, as a page on which something turns never rests.
fn walk(b: &mut Bed, mut at: impl FnMut(&mut Bed)) {
    let all: Vec<String> = b.with(|s, ctx, _| {
        let all = s.columns(ctx).into_iter().flatten();
        all.map(|(id, _)| id).collect()
    });
    let mut seen = Vec::new();
    b.dt = 0.1;
    crate::textprobe::set_bare(true);
    b.drive(&[MenuEvent::JumpBack]);
    b.drive(&[UP; 14]);
    loop {
        loop {
            b.frames(12);
            seen.push(b.focus().unwrap());
            at(b);
            if b.go(MenuDir::Down) == Some(MenuPulse::Boundary) {
                break;
            }
        }
        b.drive(&[UP; 14]);
        if b.go(MenuDir::Right) == Some(MenuPulse::Boundary) {
            break;
        }
        b.drive(&[UP; 14]);
    }
    crate::textprobe::set_bare(false);
    let mut want = all;
    want.sort();
    seen.sort();
    seen.dedup();
    assert_eq!(seen, want, "a pad reaches every place");
}

impl Bed {
    /// The pixels of a whole frame down the page at `x`.
    fn down(&mut self, x: i32) -> Vec<u8> {
        self.surface.canvas().clear(skia_safe::Color::BLACK);
        self.frames(1);
        let shot = self.surface.image_snapshot();
        let info = skia_safe::ImageInfo::new_n32_premul((1, shot.height()), None);
        let mut px = vec![0; shot.height() as usize * 4];
        let hint = skia_safe::image::CachingHint::Allow;
        assert!(shot.read_pixels(&info, &mut px, 4, (x, 0), hint));
        px
    }
}

/// What has focus stands whole on the page, and the plate shows on it: the page looks otherwise there
/// than with focus elsewhere.
#[test]
fn everything_that_takes_focus_shows_the_plate() {
    for (name, mut b) in states() {
        let mut shots: Vec<(String, Rect, Vec<u8>)> = Vec::new();
        walk(&mut b, |b| {
            let id = b.focus().unwrap();
            let r = b.place(&id);
            let page = b.rect;
            assert!(
                r.left >= page.left
                    && r.right <= page.right
                    && r.top >= page.top
                    && r.bottom <= page.bottom,
                "{name}: {id} is cut, {r:?}"
            );
            let (plate, _) = b.screen.tree().plate_rect().expect("a plate");
            assert!((plate.left - r.left).abs() <= 2.0 && (plate.top - r.top).abs() <= 2.0);
            let px = b.down(r.center_x() as i32);
            shots.push((id, r, px));
        });
        if shots.len() < 2 {
            continue;
        }
        for (i, (id, r, px)) in shots.iter().enumerate() {
            // With focus elsewhere in the column, so that the row of columns is where it was.
            let near = |s: &&(String, Rect, _)| s.1.left == r.left && !s.1.intersects(*r);
            let Some((_, _, other)) = shots.iter().find(near) else {
                continue;
            };
            let at = (r.top as usize + 5) * 4;
            assert_ne!(
                px[at..at + 4],
                other[at..at + 4],
                "{name}: {id} ({i}) has no plate"
            );
        }
    }
}

/// Back leaves the page from every state, a search first, whatever has focus.
#[test]
fn back_leaves_from_every_state() {
    for (name, mut b) in states() {
        let opened = b.screen.adding.is_some();
        let mut out = b.drive(&[MenuEvent::Back]);
        if opened {
            assert!(
                out[0].0.nav.is_none() && b.screen.adding.is_none(),
                "{name}"
            );
            assert!(b.focus().is_some(), "{name}");
            out = b.drive(&[MenuEvent::Back]);
        }
        assert!(matches!(out[0].0.nav, Some(Nav::Pop)), "{name}");
    }
}

/// The legend names a key exactly where that key acts: OK, or the directions on a volume, and Back while
/// it closes a search. Y and X do nothing here.
#[test]
fn the_legend_names_what_the_keys_do() {
    for (name, mut b) in states() {
        b.settings.pad_speaker = "pad".into();
        let speaks = b.device.platform != Platform::Web;
        b.pads.iter_mut().for_each(|p| p.audio = speaks);
        walk(&mut b, |b| {
            let (id, keys) = (b.focus().unwrap(), b.hints());
            let was = (b.screen.adding, b.screen.armed.clone());
            let [y, x, ok] = [MenuEvent::Secondary, MenuEvent::Tertiary, OK].map(|ev| {
                let did = b.drive(&[ev]).remove(0);
                did.1.filter(|p| *p != MenuPulse::Boundary)
            });
            assert_eq!((y, x), (None, None), "{name}: {id}");
            (b.screen.state_mut().adding, b.screen.state_mut().armed) = was;
            let mut want = Vec::new();
            want.extend(ok.map(|_| HintKey::Confirm));
            want.extend(id.ends_with("SpeakerVolume").then_some(HintKey::Adjust));
            want.extend(b.screen.adding.map(|_| HintKey::Back));
            assert_eq!(keys, want, "{name}: {id}");
        });
    }
}

/// The controllers of the sides of a split screen. Each side stands under its name, this one first, and
/// what one side has in focus is its own.
#[test]
fn each_side_has_its_own_focus() {
    let (pads, split) = four_sides();
    let mut sides = [0, 1].map(|_| {
        let mut b = bed(Platform::Desktop, &pads);
        b.split = Some(split.clone());
        b.drive(&[MenuEvent::JumpBack]);
        b
    });
    let was = sides[1].focus();
    sides[0].drive(&[RIGHT, DOWN]);
    sides[1].frames(1);
    assert_eq!(sides[1].focus(), was);
    let (runs, rects) = sides[1].read();
    let head = runs
        .iter()
        .find(|r| r.text == "This side")
        .expect("a heading");
    assert!(head.x0 >= rects[0].left && head.y1 < 160.0, "{head:?}");
    assert_eq!(
        sides[1].focus(),
        Some(row_id("4", Row::Identify)),
        "this side is first"
    );
}

/// Eight controllers with the longest words of all the languages: a label is whole or ends in an
/// ellipsis inside its column, and the hints of a search stand clear of what it found.
#[test]
fn every_language_keeps_to_its_columns() {
    for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            for (name, mut b) in states() {
                b.dt = 0.1;
                b.frames(12);
                crate::textprobe::begin();
                b.frames(1);
                let runs = crate::textprobe::end();
                let columns = b.columns();
                for r in runs.iter().filter(|r| r.y0 > 160.0) {
                    let of = columns.iter().find(|c| r.x0 >= c.left && r.x0 <= c.right);
                    let of = of.unwrap_or_else(|| panic!("{lang} {name}: {r:?} is in no column"));
                    assert!(
                        r.x1 <= of.right && r.y1 <= of.bottom,
                        "{lang} {name}: {r:?}"
                    );
                }
            }
        });
    }
}

/// What can be added can be taken off where it stands: a controller that came over Bluetooth has Turn
/// off and Forget in its own column.
#[test]
fn a_paired_controller_is_forgotten_where_it_stands() {
    let mut b = pairing(Platform::Desktop, Pairs::Here, &eight()[..2]);
    for i in 0..2 {
        let rows = b.with(|_, ctx, _| rows_for(&ctx.pads[i], ctx));
        assert!(rows.contains(&Row::TurnOff) && rows.contains(&Row::Forget));
    }
}
