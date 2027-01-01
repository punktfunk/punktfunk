//! What the screens say in each of the console's languages where they have the least room: on a phone held
//! upright, the narrowest screen there is.

use super::pseudo::{is_data, side_only, walk, Gate, Size};
use crate::console::Viewport;
use crate::dump::Dump;
use crate::platform::Platform;
use crate::textprobe::{self, Run};

const SCALE: f64 = 2.0;
const LANGUAGES: [&str; 6] = ["en", "de", "es", "fr", "it", "pt-BR"];

fn phone() -> Size {
    Size {
        name: "phone 780x1688",
        viewport: Viewport {
            scale: Some(SCALE),
            ..Viewport::plain(780, 1688)
        },
        platform: Platform::Desktop,
    }
}

/// What every scene of the walk says on a screen of this `size` in every language, as far as `of` accepts
/// it, each with where it is.
fn said(size: &Size, of: impl Fn(&Run) -> bool) -> Vec<String> {
    textprobe::set_bare(true);
    let mut all = Vec::new();
    for language in LANGUAGES {
        pf_l10n::with_language(language, || {
            let mut g = Gate::new(size);
            walk(&mut g);
            side_only(&mut g);
            let said = g.seen.iter().filter(|s| of(&s.run));
            all.extend(said.map(|s| format!("{language} / {}: {:?}", s.scene, s.run.text)));
        });
    }
    textprobe::set_bare(false);
    all
}

/// Every message is whole, in the longest of the languages too: on a phone, and in a window that has
/// room for a page's columns and little more. What a host or a person named may be cut.
#[test]
fn no_screen_cuts_a_message() {
    let window = Size {
        name: "window 1280x800",
        viewport: Viewport::plain(1280, 800),
        ..phone()
    };
    for size in [phone(), window] {
        let cut = said(&size, |r| r.cut && !is_data(&r.text));
        assert!(cut.is_empty(), "{}\n{}", size.name, cut.join("\n"));
    }
}

/// Every state of every page says to a screen reader what has focus in it, or what the page is where
/// nothing in it takes focus.
#[test]
fn every_scene_speaks() {
    textprobe::set_bare(true);
    let mut g = Gate::new(&phone());
    walk(&mut g);
    side_only(&mut g);
    textprobe::set_bare(false);
    assert!(g.silent.is_empty(), "{}", g.silent.join("\n"));
}

/// A phone's size, or `PF_DUMP_SIZE` with its scale.
fn asked(d: &mut Dump) -> Size {
    if std::env::var("PF_DUMP_SIZE").is_err() {
        d.scale = Some(SCALE);
    }
    Size {
        viewport: d.viewport(),
        ..phone()
    }
}

/// Prints what is cut in any language, at the size that a dump takes.
#[test]
#[ignore]
fn list_what_is_cut() {
    let size = asked(&mut Dump::from_env((780, 1688)));
    said(&size, |r| r.cut)
        .iter()
        .for_each(|line| println!("cut: {line}"));
}

/// The scenes of the walk whose name has `PF_DUMP_SCENE` in it, at a phone's size or `PF_DUMP_SIZE`, in
/// `PF_DUMP_LANG` and on `PF_DUMP_GROUND`. A picture is called as its scene.
#[test]
#[ignore]
fn dump_scenes() {
    let of = std::env::var("PF_DUMP_SCENE").unwrap_or_default();
    let mut d = Dump::from_env((780, 1688));
    let mut g = Gate::new(&asked(&mut d));
    g.shots = Some((d, of));
    textprobe::set_bare(true);
    walk(&mut g);
    side_only(&mut g);
    textprobe::set_bare(false);
}
