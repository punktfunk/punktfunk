//! Every scene of the controllers dumps, and the console's own dump in a short side, walked
//! without a file written: no focus plate is cut by its clip or its canvas, and every scene
//! draws. No point of a console's screen carries more than two blurs. The walk is the dumps' own scenes, so a scene added to a dump is held here too. It
//! draws on surfaces that keep no pixels: a plate's record is its rect and its clip.

use super::{dump_sides_board as board, dump_sides_map as map, dump_sides_window as window};
use crate::dump::Dump;

/// The console's own dump walk at `size` px, at `scale`. A frame named `_…` stands between two
/// screens to let one settle, `02-transition` catches a push half done, and
/// `01c-home-plate-travel` a plate mid-hop: each carries a plate off the screen on purpose, so
/// none is read.
fn console_walk(size: (i32, i32), scale: f64) {
    use crate::shell::Shell;
    let d = Dump::blind(size, Some(scale));
    let fonts = crate::theme::build_fonts().unwrap();
    let blurs = |name: &str| {
        let most = crate::blur::stacked();
        if most > 2 {
            crate::dump::say(format!(
                "dump: console {name} at {size:?}: {most} blurs on a point"
            ));
        }
    };
    let mut dump = |s: &mut Shell, frames: usize, sleep_ms: u64, name: &str, pad: bool| {
        let step = sleep_ms as f64 / 1000.0 + 0.004;
        s.fake_clock = Some((s.fake_clock.map_or(0.0, |(t, _)| t), step));
        let mut surface = d.surface();
        let (name_pad, pref) = (
            pad.then_some("Xbox Wireless Controller"),
            pad.then_some(punktfunk_core::config::GamepadPref::Xbox360),
        );
        for _ in 0..frames {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, name_pad, pref, &[]);
        }
        let travel = ["02-transition", "01c-home-plate-travel"];
        if !name.starts_with('_') && !travel.contains(&name) {
            blurs(name);
            d.save(&mut surface, &format!("console {name}"));
        }
    };
    let mut short = |s: &mut Shell, name: &str| {
        let mut surface = d.surface();
        for _ in 0..60 {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        }
        blurs(name);
        d.save(&mut surface, &format!("console {name}"));
    };
    super::shots::dump_walk(&mut dump, &mut short);
}

/// A short side's least scale.
const FLOOR: f64 = crate::theme::SIDE_FLOOR;

/// One group of scenes at one size.
type Job = Box<dyn FnOnce() + Send>;

/// The controllers scenes in a side `size` px at `scale`: the board's groups, the map's and the
/// stream's.
fn side(size: (i32, i32), scale: Option<f64>) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    for group in board::GROUPS {
        jobs.push(Box::new(move || {
            group(&board::Rig::new(Dump::blind(size, scale)));
        }));
    }
    for group in map::GROUPS {
        jobs.push(Box::new(move || {
            group(&map::Rig::new(Dump::blind(size, scale)));
        }));
    }
    jobs.push(Box::new(move || {
        crate::stream::chrome::tests::scenes(&Dump::blind(size, scale));
    }));
    jobs
}

/// The scenes of a window `size` px of sides.
fn window(size: (i32, i32)) -> Vec<Job> {
    vec![Box::new(move || {
        window::scenes(&map::Rig::new(Dump::blind(size, None)));
    })]
}

/// The `dump:` lines of every job, in English with the backdrop skipped. The jobs of one size
/// run in turn: the harness runs the sizes side by side.
fn walk(jobs: Vec<Job>) -> Vec<String> {
    crate::textprobe::set_bare(true);
    for job in jobs {
        pf_l10n::with_language("en", job);
    }
    crate::textprobe::set_bare(false);
    let mut said = crate::dump::said();
    said.sort();
    said
}

/// One test per size, so the harness spreads the sizes over its threads.
macro_rules! walks {
    ($($name:ident: $jobs:expr;)*) => {$(
        #[test]
        fn $name() {
            let said = walk($jobs);
            assert!(said.is_empty(), "\n{}", said.join("\n"));
        }
    )*};
}

// The Deck whole and each of its sides, the least sides and tv-quarter. tv, tv-half and
// tv-stacked are left out.
// A window 1068x450 holds two sides at most (`Sides::least`), so its dump's scenes of three and
// four sides are no window a person meets. The console's own screens are walked in a short side.
walks! {
    plates_hold_in_deck_quarter: side((640, 400), Some(0.9));
    plates_hold_in_least_quarter: side((534, 450), Some(0.9));
    plates_hold_in_least_half: side((534, 450), None);
    plates_hold_in_the_whole_deck: side((1280, 800), None);
    plates_hold_in_deck_half: side((640, 800), Some(1.0));
    plates_hold_in_deck_stacked: side((1280, 400), Some(0.9));
    plates_hold_in_tv_quarter: side((960, 540), Some(0.9));
    plates_hold_in_the_deck_window: window((1280, 800));
    plates_hold_in_the_tv_window: window((1920, 1080));
    plates_hold_in_the_least_four_window: window((1068, 900));
    console_plates_hold_in_deck_quarter: vec![Box::new(|| console_walk((640, 400), FLOOR))];
    console_plates_hold_in_least_quarter: vec![Box::new(|| console_walk((534, 450), FLOOR))];
    console_plates_hold_in_the_tall_narrow_side: vec![Box::new(|| console_walk((534, 900), 1.125))];
}
