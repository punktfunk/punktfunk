//! Two consoles in one process, one per side of a split screen: each takes its own answers,
//! draws only inside its part of the window, and shares the hosts, the fonts and the covers.
//! One test per row of the one-console-per-process table (`pf-console-ui-components.md` §4.6 in
//! the planning repo).

use super::*;
use crate::console::ConsoleHandles;
use crate::screens::pair::{Offer, Pair};
use crate::screens::ConnectIntent;
use pf_client_core::sides::Rect as Part;

fn console(handles: &ConsoleHandles, stack: Vec<Screen>) -> Shell {
    fake_home();
    let (console, library) = (handles.console.clone(), handles.library.clone());
    let bus = handles.bus.clone();
    let mut s = Shell::new(console, library, bus, test_options(), stack).unwrap();
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s
}

/// The handles of two consoles in one process, with the test's hosts listed once.
fn two() -> (ConsoleHandles, ConsoleHandles) {
    let a = ConsoleHandles::new();
    let b = a.another();
    a.console.set_hosts(hosts());
    (a, b)
}

/// The plan's bar: two consoles open two hosts, one pairs and the other wakes, and neither
/// sees the other's answer, its toast or its command.
#[test]
fn two_consoles_pair_one_host_wake_another_and_keep_their_answers() {
    let (ha, hb) = two();
    let rows = hosts();
    let attic = HostRow {
        key: "cc33".into(),
        name: "Attic".into(),
        fp_hex: "cc33".into(),
        addr: "10.0.0.22".into(),
        ..rows[1].clone()
    };
    let pair = crate::view::Hosted::of(Pair::new(&attic, "deck", Offer::Any));
    let pair = Screen::Pair(pair);
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new()), pair]);
    let mut b = console(&hb, vec![Screen::Home(HomeScreen::new())]);
    a.sync();
    b.sync();
    assert_eq!(
        b.hosts.len(),
        rows.len(),
        "the hosts are listed once for both"
    );

    super::bar::settle(&mut a);
    // A asks the attic's host for access; B connects to Office Tower, which sleeps.
    a.handle_menu(MenuEvent::Confirm);
    b.apply(Outbox {
        connect: Some(ConnectIntent::to_host(&rows[1], None)),
        ..Outbox::default()
    });
    let (sent_a, sent_b) = (ha.bus.drain(), hb.bus.drain());
    let asked = (sent_a.iter())
        .find_map(|c| match c {
            ConsoleCmd::RequestAccess { req, .. } => Some(req.clone()),
            _ => None,
        })
        .expect("A asked for access");
    let woke = (sent_b.iter())
        .find_map(|c| match c {
            ConsoleCmd::Wake { req, .. } => Some(req.clone()),
            _ => None,
        })
        .expect("B asked for a wake");
    assert!(!sent_a.iter().any(|c| matches!(c, ConsoleCmd::Wake { .. })));
    assert!(!(sent_b.iter()).any(|c| matches!(c, ConsoleCmd::RequestAccess { .. })));

    // The service answers each console on its own handles.
    ha.console.set_pair(PairStatus {
        req: asked,
        phase: PairPhase::Paired {
            key: attic.key.clone(),
        },
    });
    hb.console.set_wake(Some(WakeStatus {
        req: woke,
        key: rows[1].key.clone(),
        name: rows[1].name.clone(),
        seconds: 4,
        timed_out: false,
        online: true,
        then_connect: true,
    }));
    a.sync();
    b.sync();

    assert!(
        !matches!(a.stack.last(), Some(Screen::Pair(_))),
        "A's pairing closed A's screen"
    );
    assert!(a.toast.is_some(), "A says it paired");
    assert!(b.toast.is_none(), "B shows no word of A's pairing");
    assert!(
        a.wake.card().is_none() && a.take_action().is_none(),
        "A never woke"
    );
    let launches = std::iter::from_fn(|| b.take_action())
        .filter(|act| matches!(act, OverlayAction::Launch { .. }))
        .count();
    assert_eq!(launches, 1, "B's woken host connects, on B");
    assert!(matches!(b.stack.as_slice(), [Screen::Home(_)]));
}

/// Row: the take-once slots. Each answer waits for the console it was written to; the hosts
/// are the process's.
#[test]
fn each_console_takes_only_its_own_answers() {
    use crate::model::{PadTestState, SpeedStatus};
    use punktfunk_core::quic::v2::msg::ProfileUnlock;
    let (ha, hb) = two();
    let (a, b) = (&ha.console, &hb.console);
    a.set_notice("a".into());
    a.set_device_code("1234".into());
    a.set_pad_test(PadTestState::default());
    a.set_launch_refused("no".into());
    a.set_first_picture();
    a.set_speed(Some(SpeedStatus::new(
        "aa11".into(),
        "Living Room PC".into(),
    )));
    a.put_unlock(Some(ProfileUnlock {
        kind: punktfunk_core::quic::v2::msg::UNLOCK_PASSWORD,
        secret: Vec::from(*b"pw").into(),
        stay_signed_in: false,
        enroll_alg: 0,
        enroll_key: Vec::new(),
    }));
    a.put_wake(Some(WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: "Office Tower".into(),
        seconds: 0,
        timed_out: false,
        online: false,
        then_connect: false,
    }));
    a.set_pair(PairStatus {
        req: Default::default(),
        phase: PairPhase::Busy,
    });
    assert_eq!(b.take_notice(), None);
    assert_eq!(b.take_device_code(), None);
    assert_eq!(b.take_pad_test(), None);
    assert_eq!(b.take_launch_refused(), None);
    assert!(!b.take_first_picture() && a.take_first_picture());
    assert_eq!(b.speed(), None);
    assert!(b.take_unlock().is_none());
    assert_eq!(b.wake(), None);
    assert_eq!(b.pair().phase, PairPhase::Idle);
    assert_eq!(a.take_notice().as_deref(), Some("a"));
    assert_eq!(a.take_device_code().as_deref(), Some("1234"));
    assert!(a.take_pad_test().is_some() && a.take_launch_refused().is_some());
    assert!(a.speed().is_some() && a.take_unlock().is_some() && a.wake().is_some());
    assert_eq!(a.pair().phase, PairPhase::Busy);
    assert_eq!(b.hosts_snapshot().0, hosts(), "one host list for both");
}

/// Row: the bus. A command carries the console that sent it: each drains its own, in order,
/// and a wait on one handle wakes for the other's.
#[test]
fn each_console_drains_only_its_own_commands() {
    let (ha, hb) = two();
    ha.bus.send(ConsoleCmd::PadTest {
        on: true,
        pad: None,
    });
    hb.bus.send(ConsoleCmd::CancelWake);
    ha.bus.send(ConsoleCmd::Probe);
    let a = ha.bus.wait(std::time::Duration::from_secs(30));
    assert_eq!(
        a,
        [
            ConsoleCmd::PadTest {
                on: true,
                pad: None,
            },
            ConsoleCmd::Probe
        ]
    );
    assert_eq!(hb.bus.drain(), [ConsoleCmd::CancelWake]);
    hb.bus.send(ConsoleCmd::Probe);
    assert!(ha.bus.wait(std::time::Duration::from_secs(30)).is_empty());
    assert_eq!(hb.bus.drain(), [ConsoleCmd::Probe]);
}

/// Row: the catalogue. Each console's list and art scale are its own.
#[test]
fn each_console_has_its_own_catalogue() {
    let (ha, hb) = two();
    let game = crate::library::LibraryGame {
        id: "steam:570".into(),
        title: "Dota 2".into(),
        store: "steam".into(),
        ..Default::default()
    };
    ha.library.set_games(&ha.library.req(), vec![game]);
    ha.library.set_art_scale(2.0);
    assert!(!ha.library.snapshot().games.is_empty());
    assert!(hb.library.snapshot().games.is_empty());
    assert_eq!(hb.library.art_scale(), None);
}

/// Row: a stream puts only its own console's list to sleep.
#[test]
fn a_stream_marks_only_its_own_console() {
    let (ha, hb) = two();
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new())]);
    a.session_phase(pf_client_core::console::SessionPhase::Streaming);
    assert!(ha.console.streaming() && !hb.console.streaming());
}

/// Row: the covers. Two consoles at different scales each keep their covers.
#[test]
fn covers_at_two_scales_live_side_by_side() {
    use crate::art::{share_cover, shared_cover};
    let img = skia_safe::surfaces::raster_n32_premul((4, 6))
        .unwrap()
        .image_snapshot();
    share_cover("aa11", "steam:1", 1.0, &img, 8);
    share_cover("aa11", "steam:1", 0.75, &img, 8);
    share_cover("aa11", "steam:2", 0.75, &img, 8);
    assert!(
        shared_cover("aa11", "steam:1", 1.0).is_some(),
        "the k 1 cover"
    );
    assert!(shared_cover("aa11", "steam:1", 0.75).is_some());
    assert!(
        shared_cover("aa11", "steam:2", 1.0).is_none(),
        "never shared at k 1"
    );
}

/// Row: the GPU cache. Each console adds its own budget; one console's is today's.
#[test]
fn the_gpu_budget_covers_every_console() {
    use crate::shell::{gpu_cache_budget, DEFAULT_GPU_CACHE_BYTES as BASE};
    assert_eq!(gpu_cache_budget(BASE, [1.0]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [1.0, 2.7]), 5 * BASE);
    assert_eq!(gpu_cache_budget(BASE, [2.7, 1.0]), 5 * BASE);
}

/// A canvas of `w` × `h`, every pixel the colour a console never paints.
fn marked(w: i32, h: i32) -> skia_safe::Surface {
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    surface.canvas().clear(skia_safe::Color::MAGENTA);
    surface
}

pub(super) fn pixels(
    surface: &mut skia_safe::Surface,
    at: (i32, i32),
    size: (i32, i32),
) -> Vec<u8> {
    let info = skia_safe::ImageInfo::new_n32_premul(size, None);
    let mut px = vec![0u8; (size.0 * size.1 * 4) as usize];
    assert!(surface.read_pixels(&info, &mut px, (size.0 * 4) as usize, at));
    px
}

/// One console's part that is the whole window draws exactly what the whole-window draw did.
#[test]
fn a_part_that_is_the_window_draws_as_the_window_did() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h) = (640, 400);
    let mut before = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let mut after = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let (mut s1, mut s2) = (marked(w, h), marked(w, h));
    let whole = Part {
        x: 0,
        y: 0,
        w: w as u32,
        h: h as u32,
    };
    for _ in 0..3 {
        let clock = fonts.clock();
        before.render(s1.canvas(), w as u32, h as u32, &fonts, None, None, &[]);
        assert_eq!(fonts.clock(), clock + 1, "one tick a frame, as before");
        fonts.begin_frame();
        after.render_part(s2.canvas(), whole, &fonts, None, None, &[]);
    }
    assert_eq!(after.last_k, before.last_k);
    assert!(pixels(&mut s1, (0, 0), (w, h)) == pixels(&mut s2, (0, 0), (w, h)));
}

/// Rows: the backdrop and the trays, the pointer, the scale rule. A console in the right half
/// paints nothing left of it, draws there what it draws alone on a canvas of its size, takes
/// pointers in its own pixels, and lays out at its height's `k`.
#[test]
fn a_console_in_a_part_stays_inside_it() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h) = (1280, 800);
    let mut alone = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let mut right = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let (mut s1, mut s2) = (marked(w / 2, h), marked(w, h));
    let half = Part {
        x: (w / 2) as u32,
        y: 0,
        w: (w / 2) as u32,
        h: h as u32,
    };
    for _ in 0..3 {
        fonts.begin_frame();
        alone.render_part(s1.canvas(), half_at_origin(half), &fonts, None, None, &[]);
        fonts.begin_frame();
        right.render_part(s2.canvas(), half, &fonts, None, None, &[]);
    }
    let magenta = skia_safe::Color::MAGENTA;
    let left = pixels(&mut s2, (0, 0), (w / 2, h));
    let untouched = left
        .chunks(4)
        .all(|p| p == [magenta.b(), magenta.g(), magenta.r(), magenta.a()]);
    assert!(untouched, "the right console painted over its neighbour");
    // Past the seam on its inner edge, a band's blur maps its lines through the device offset.
    // That rounds a blurred pixel by up to 3 levels; a wrong offset or a neighbour's paint
    // differs by tens.
    let seam = (crate::theme::HAIRLINE * right.last_k).round().max(1.0) as i32;
    let (p1, p2) = (
        pixels(&mut s1, (seam, 0), (w / 2 - seam, h)),
        pixels(&mut s2, (w / 2 + seam, 0), (w / 2 - seam, h)),
    );
    let worst = p1.iter().zip(&p2).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(
        worst <= Some(4),
        "the part differs from the console drawn alone: {worst:?}"
    );
    let (e1, e2) = (
        pixels(&mut s1, (0, 0), (seam, h)),
        pixels(&mut s2, (w / 2, 0), (seam, h)),
    );
    assert_ne!(e1, e2, "the part draws its seam on its inner edge");
    assert_eq!(right.last_k, crate::theme::scale_for(f64::from(h)));
    assert_eq!(
        right.hint_rects(),
        alone.hint_rects(),
        "hit boxes in its own pixels"
    );
    for x in (0..w / 2).step_by(8) {
        let at = |s: &mut Shell| s.picture.pointer(pointer_at(f64::from(x), 50.0)).1;
        assert_eq!(at(&mut right), at(&mut alone), "the strip at x {x}");
    }

    let mut stacked = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let bottom = Part {
        x: 0,
        y: (h / 2) as u32,
        w: w as u32,
        h: (h / 2) as u32,
    };
    fonts.begin_frame();
    stacked.render_part(s2.canvas(), bottom, &fonts, None, None, &[]);
    assert_eq!(
        stacked.last_k,
        crate::theme::SIDE_FLOOR,
        "under the floor of a side"
    );
}

/// A side's console at a side's sizes: a part shorter than its window draws at the side
/// floor, a part as tall as the window at its height's `k`, and a whole window of a quarter's
/// size at the scale rule's own floor, as before. The on-screen keyboard and a toast lie inside
/// the part.
#[test]
fn a_sides_keyboard_and_toast_stay_inside_its_part() {
    let fonts = crate::theme::build_fonts().unwrap();
    let side = |x, y, w, h| Part { x, y, w, h };
    let rows = [
        ((1420, 800), side(710, 0, 710, 800), 1.0),
        (
            (1066, 1200),
            side(0, 600, 1066, 600),
            crate::theme::SIDE_FLOOR,
        ),
        (
            (1920, 1080),
            side(960, 540, 960, 540),
            crate::theme::SIDE_FLOOR,
        ),
        ((960, 540), side(0, 0, 960, 540), 0.75),
    ];
    let toast = "Dota 2 is hidden for Kid";
    for ((ww, wh), part, k) in rows {
        let add = crate::view::Hosted::of(crate::screens::add_host::AddHost::new());
        let mut s = console(&ConsoleHandles::new(), vec![Screen::AddHost(add)]);
        let mut surface = marked(ww, wh);
        let mut frame = |s: &mut Shell| {
            fonts.begin_frame();
            s.render_part(surface.canvas(), part, &fonts, None, None, &[]);
        };
        frame(&mut s);
        s.handle_menu(MenuEvent::Confirm);
        s.show_toast(toast.into());
        for _ in 0..60 {
            frame(&mut s);
        }
        assert!(s.editing(), "{part:?}: the keyboard is up");
        assert_eq!(s.last_k, k, "{part:?}");
        crate::textprobe::begin();
        frame(&mut s);
        let runs = crate::textprobe::end();
        assert!(
            runs.iter().any(|r| r.text == toast),
            "{part:?}: the toast shows"
        );
        let (w, h) = (part.w as f32 + 0.5, part.h as f32 + 0.5);
        for r in &runs {
            let inside = r.x0 >= -0.5 && r.x1 <= w && r.y0 >= -0.5 && r.y1 <= h;
            assert!(inside, "{part:?}: {r:?} leaves the part");
        }
    }
}

fn half_at_origin(part: Part) -> Part {
    Part { x: 0, y: 0, ..part }
}

fn pointer_at(x: f64, y: f64) -> crate::pointer::Pointer {
    crate::pointer::Pointer {
        x,
        y,
        kind: crate::pointer::PointerKind::Press,
    }
}

/// Row: the paragraph clock. A window frame of two consoles ticks it once, so neither reaps
/// the other's paragraphs.
#[test]
fn two_consoles_tick_the_paragraph_clock_once_a_frame() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(1280, 800);
    let (ha, hb) = two();
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new())]);
    let mut b = console(&hb, vec![Screen::Home(HomeScreen::new())]);
    let (left, right) = (
        Part {
            x: 0,
            y: 0,
            w: 640,
            h: 800,
        },
        Part {
            x: 640,
            y: 0,
            w: 640,
            h: 800,
        },
    );
    let clock = fonts.clock();
    fonts.begin_frame();
    a.render_part(surface.canvas(), left, &fonts, None, None, &[]);
    b.render_part(surface.canvas(), right, &fonts, None, None, &[]);
    assert_eq!(fonts.clock(), clock + 1);
}

/// Row: the language. It is the device's, so two consoles show the same words.
#[test]
fn two_consoles_speak_one_language() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(1280, 800);
    let (ha, hb) = two();
    let (texts_a, texts_b) = pf_l10n::with_language("de", || {
        let mut a = console(&ha, vec![Screen::Home(HomeScreen::new())]);
        let mut b = console(&hb, vec![Screen::Home(HomeScreen::new())]);
        let mut texts = |s: &mut Shell, part| {
            crate::textprobe::set_bare(true);
            crate::textprobe::begin();
            fonts.begin_frame();
            s.render_part(surface.canvas(), part, &fonts, None, None, &[]);
            let runs = crate::textprobe::end();
            crate::textprobe::set_bare(false);
            runs.into_iter().map(|r| r.text).collect::<Vec<_>>()
        };
        let left = Part {
            x: 0,
            y: 0,
            w: 640,
            h: 800,
        };
        let a = texts(&mut a, left);
        let b = texts(&mut b, Part { x: 640, ..left });
        (a, b)
    });
    let settings = pf_l10n::with_language("de", || Tab::Settings.name());
    assert!(texts_a.iter().any(|t| t == settings), "{texts_a:?}");
    assert_eq!(texts_a, texts_b);
}

/// Two consoles over one store: a setting one side saves shows on the other by its next frame.
#[test]
fn a_setting_saved_on_one_side_shows_on_the_other() {
    let (ha, hb) = two();
    let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
        pf_client_core::trust::Settings::default(),
        Vec::new(),
    ));
    let console = |h: &ConsoleHandles| {
        let mut opts = test_options();
        opts.store = Some(store.clone());
        let stack = vec![Screen::Home(HomeScreen::new())];
        let (console, library, bus) = (h.console.clone(), h.library.clone(), h.bus.clone());
        let mut s = Shell::new(console, library, bus, opts, stack).unwrap();
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        s
    };
    let (mut left, mut right) = (console(&ha), console(&hb));
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    right.render(surface.canvas(), 640, 400, &fonts, None, None, &[]);
    assert_eq!(right.settings.ui_palette, "violet");
    let (mut ctx, _) = left.ctx_and_top();
    ctx.write(|c| {
        c.settings.ui_palette = "graphite".into();
        true
    });
    right.render(surface.canvas(), 640, 400, &fonts, None, None, &[]);
    assert_eq!(right.settings.ui_palette, "graphite");
}

/// Change order acts on everyone: while it runs, a console that did not start it shows its
/// screen too, sends no start of its own, and its Back ends the ask. The ask's end closes the
/// screen on both, and a console over a stream opens none.
#[test]
fn change_order_shows_on_every_console_side() {
    use crate::screens::change_order::ChangeOrderScreen;
    let (ha, hb) = two();
    let order = || Screen::ChangeOrder(Hosted::of(ChangeOrderScreen));
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new()), order()]);
    let mut b = console(&hb, vec![Screen::Home(HomeScreen::new())]);
    let mut c = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    c.in_stream = true;
    let pad = |waits_on| PadInfo {
        name: "Xbox".into(),
        id: "1".into(),
        number: Some(1),
        forwarded: true,
        waits_on,
        ..Default::default()
    };
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(640, 400);
    let mut frame = |s: &mut Shell, waits: Option<u8>| {
        s.render(
            surface.canvas(),
            640,
            400,
            &fonts,
            None,
            None,
            &[pad(waits)],
        );
    };
    let asks = |h: &ConsoleHandles| -> Vec<String> {
        (h.bus.drain().into_iter())
            .filter_map(|c| match c {
                ConsoleCmd::PadAction { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    };
    let shows = |s: &Shell| matches!(s.stack.last(), Some(Screen::ChangeOrder(_)));
    for s in [&mut a, &mut b, &mut c] {
        frame(s, None);
    }
    assert_eq!(asks(&ha), ["order_start"]);
    for s in [&mut a, &mut b, &mut c] {
        frame(s, Some(1));
        frame(s, Some(1));
    }
    assert!(shows(&b), "B shows the ask A started");
    assert!(!shows(&c), "a console over a stream shows nothing");
    assert!(asks(&hb).is_empty(), "B starts nothing of its own");

    finish_motion(&mut b);
    b.handle_menu(MenuEvent::Back);
    frame(&mut b, Some(1));
    assert!(!shows(&b));
    assert_eq!(asks(&hb), ["order_back"], "B's Back ends it for everyone");
    for _ in 0..3 {
        frame(&mut a, None);
        frame(&mut b, None);
    }
    assert!(!shows(&a), "the ask's end closes A's screen");
    assert_eq!(asks(&ha), ["order_back"]);

    // The next ask opens B again, and its end closes it with no press.
    for s in [&mut a, &mut b] {
        frame(s, Some(1));
        frame(s, Some(1));
    }
    assert!(shows(&b));
    frame(&mut b, None);
    frame(&mut b, None);
    assert!(!shows(&b));
}

/// A person who starts Change order and leaves it before the pad list reports the ask sees
/// the screen stay shut when the report comes late.
#[test]
fn a_change_order_left_at_once_stays_shut() {
    use crate::screens::change_order::ChangeOrderScreen;
    let h = ConsoleHandles::new();
    let order = Screen::ChangeOrder(Hosted::of(ChangeOrderScreen));
    let mut a = console(&h, vec![Screen::Home(HomeScreen::new()), order]);
    let pad = |waits_on| PadInfo {
        name: "Xbox".into(),
        id: "1".into(),
        number: Some(1),
        forwarded: true,
        waits_on,
        ..Default::default()
    };
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(640, 400);
    let mut frame = |s: &mut Shell, waits: Option<u8>| {
        let pads = [pad(waits)];
        s.render(surface.canvas(), 640, 400, &fonts, None, None, &pads);
    };
    let shows = |s: &Shell| matches!(s.stack.last(), Some(Screen::ChangeOrder(_)));
    frame(&mut a, None);
    finish_motion(&mut a);
    a.handle_menu(MenuEvent::Back);
    frame(&mut a, None);
    assert!(!shows(&a));
    frame(&mut a, Some(1));
    frame(&mut a, Some(1));
    assert!(!shows(&a), "its own ask, reported late, opens nothing");
    frame(&mut a, None);
    // Another console's ask, later, opens the screen here.
    frame(&mut a, Some(1));
    assert!(shows(&a));
}

/// A console side of a split with no controller and not the keyboard on it says nobody is on
/// it, until someone moves there. A side with the keyboard says nothing, nor does one side.
#[test]
fn a_console_side_with_nobody_on_it_says_so() {
    use pf_client_core::sides::{Sides, Who};
    let title = pf_l10n::console::console_side_nobody_title();
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(640, 400);
    let mut says = |s: &mut Shell| {
        crate::textprobe::begin();
        s.render(surface.canvas(), 640, 400, &fonts, None, None, &[]);
        crate::textprobe::end().iter().any(|r| r.text == title)
    };
    let mut sides = Sides::new(4);
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    sides.gone(2);
    let home = || vec![Screen::Home(HomeScreen::new())];
    let mut s = console(&ConsoleHandles::new(), home());
    s.set_sides(&sides, right, |_| None);
    assert!(says(&mut s), "nobody is on the right");
    sides.place(2, right);
    s.set_sides(&sides, right, |_| None);
    assert!(!says(&mut s), "a controller moved there");
    let mut l = console(&ConsoleHandles::new(), home());
    l.set_sides(&sides, left, |_| None);
    assert!(!says(&mut l), "the keyboard is on the left");
    let mut one = console(&ConsoleHandles::new(), home());
    let mut alone = Sides::new(4);
    alone.click(left);
    one.set_sides(&alone, left, |_| None);
    assert!(!says(&mut one), "one side");
}

/// Closing a side puts its controllers on the side next to it, and that side's console names
/// each one in a notice of its own, one after another. A console over a stream says nothing.
#[test]
fn a_closed_sides_controllers_are_told_where_they_land() {
    use pf_client_core::sides::{Sides, Who};
    let pad = |n: u8| PadInfo {
        name: format!("Pad {n}"),
        id: n.to_string(),
        number: Some(n),
        forwarded: true,
        ..Default::default()
    };
    let pads = [pad(1), pad(2), pad(3)];
    let mut sides = Sides::new(4);
    let left = sides.keyboard();
    sides.came_into_use(1);
    let right = sides.open(Who::Pad(2)).unwrap();
    sides.place(3, right);
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = marked(640, 400);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 640, 400, &fonts, None, None, &pads);
    let toast = |s: &Shell| s.toast.as_ref().map(|t| (t.text.clone(), t.tag));
    let mut s = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    let mut streaming = console(
        &ConsoleHandles::new(),
        vec![Screen::Home(HomeScreen::new())],
    );
    streaming.in_stream = true;
    for c in [&mut s, &mut streaming] {
        c.set_sides(&sides, left, |_| None);
        frame(c);
    }
    assert_eq!(toast(&s), None);
    sides.close(right);
    for c in [&mut s, &mut streaming] {
        c.set_sides(&sides, left, |_| None);
    }
    let said = |n| Some((format!("Player {n} plays on this side now"), Some(n)));
    assert_eq!(toast(&s), said(2));
    assert_eq!(toast(&streaming), None, "a stream side says nothing");
    let (t, step) = s.fake_clock.unwrap();
    s.fake_clock = Some((t + crate::theme::fade::NOTICE_LIFE, step));
    s.in_stream = true;
    s.sync();
    assert_eq!(toast(&s), None, "over a stream the next one waits");
    s.in_stream = false;
    frame(&mut s);
    assert_eq!(toast(&s), said(3), "the next controller's notice follows");
}
