//! The wait for a title, on that title's picture: each of its states in the console.

use super::bar::draw;
use super::home::{save, settle};
use super::title::on_home;
use super::*;
use crate::core::connect::{Asking, Connecting};
use crate::core::hold::{LaunchHost, Launching};
use crate::core::seat::SeatWait;
use crate::core::wake::Wake;
use crate::glyphs::{Hint, HintKey};
use crate::screens::home::tests::gallery::Pictures;
use pf_client_core::library::DownloadProgress;

const TITLE: &str = "Harbour Lights";
/// The host that the console is on.
const HOST: &str = "Living Room PC";
/// As long as a host's sentence gets.
const WHY: &str =
    "Harbour Lights didn't download \u{2014} the drive that the store keeps its games on \
    has no room left for it. Make some room on the host and start it again.";

/// A console on the page of the first title of Home: with a wide picture, or with a cover alone.
fn on_page(d: &Dump, bare: &[usize]) -> Shell {
    let (mut s, _console) = on_home(d, bare, false);
    s.handle_menu(MenuEvent::Tertiary);
    settle(&mut s, d, &mut Pictures::default());
    s
}

fn intent(s: &Shell) -> ConnectIntent {
    let games = s.library.snapshot().games;
    let game = games.iter().find(|g| g.title == TITLE).unwrap();
    ConnectIntent::to_host(&s.hosts[0], Some((&game.id, &game.title)))
}

fn waking(s: &mut Shell, timed_out: bool) {
    let card = WakeStatus {
        req: Default::default(),
        key: s.hosts[0].key.clone(),
        name: s.hosts[0].name.clone(),
        seconds: 12,
        timed_out,
        online: false,
        then_connect: true,
    };
    let waiting = Some(Box::new(intent(s)));
    s.wake = Wake::Up { card, waiting };
}

fn asking(s: &mut Shell) {
    s.wake = Wake::Down;
    let intent = intent(s);
    let ask = Box::new(Asking {
        ask: crate::screens::ProfileAsk::of(&s.hosts[0]).expect("a paired host asks"),
        relist: None,
        intent: intent.clone(),
    });
    let card = Some(Connecting::new(Some(intent.title), s.field_up));
    s.connect = Connect::Asking { ask, card };
}

fn seat(s: &mut Shell) {
    s.connect = Connect::SeatWait(SeatWait {
        intent: intent(s),
        mgmt: 47990,
        id: "kid".into(),
        name: "Kid".into(),
        detail: None,
        appear: s.field_up,
    });
}

/// The hold as `change` leaves it.
fn hold(s: &mut Shell, change: impl FnOnce(&mut Launching)) {
    s.wake = Wake::Down;
    let ConnectIntent { launch, .. } = intent(s);
    let host = LaunchHost {
        id: launch.unwrap(),
        addr: s.hosts[0].addr.clone(),
        mgmt: 47990,
        fp_hex: s.hosts[0].fp_hex.clone(),
    };
    let game = Events::title(&s.library, &host.id).unwrap();
    let mut hold = Launching::new(host, &game, s.field_up);
    change(&mut hold);
    s.connect = Connect::Launching(hold);
}

fn download(total: Option<u64>) -> Option<DownloadProgress> {
    Some(DownloadProgress {
        app_id: "steam:0".into(),
        state: "downloading".into(),
        done_bytes: 21_000_000_000,
        total_bytes: total,
        ..Default::default()
    })
}

type Raise = fn(&mut Shell);
/// A state's name, whether it has a spinner, its word, the line under that, and its keys.
type Says<'a> = (&'a str, bool, &'a str, &'a str, Vec<(HintKey, &'a str)>);

/// Each state of the wait in the order that a launch goes through them.
const STATES: [(&str, Raise); 11] = [
    ("waking", |s| waking(s, false)),
    ("parked", |s| waking(s, true)),
    ("asking", asking),
    ("seat", seat),
    ("connecting", |s| hold(s, |_| {})),
    ("download", |s| {
        hold(s, |l| l.download = download(Some(48_000_000_000)))
    }),
    ("download, no total", |s| {
        hold(s, |l| l.download = download(None))
    }),
    ("starting", |s| hold(s, |l| l.connected = true)),
    ("window", |s| {
        hold(s, |l| (l.connected, l.window_wait) = (true, true))
    }),
    ("failed, dial out", |s| {
        hold(s, |l| l.failed = Some(WHY.into()))
    }),
    ("failed", |s| {
        hold(s, |l| (l.connected, l.failed) = (true, Some(WHY.into())))
    }),
];

/// The words that the last frame of `s` wrote over all else.
fn words(s: &mut Shell, d: &Dump) -> Vec<String> {
    crate::textprobe::begin();
    draw(s, d, &mut d.surface(), 1);
    let runs = crate::textprobe::end();
    let top = runs.iter().map(|r| r.layer).max().unwrap_or(0);
    let on_screen = (runs.into_iter()).filter(|r| r.layer == top && r.x1 > 0.0);
    on_screen.map(|r| r.text).collect()
}

/// Each state says what today's card for it says, on the title's page: its words, then its keys. A
/// failure has no spinner, and names the next move in the legend.
#[test]
fn each_state_keeps_its_words_and_keys() {
    use pf_l10n::{client as l, common as c};
    let d = Dump::blind((1280, 800), None);
    let (back, ok) = (HintKey::Back, HintKey::Confirm);
    let kid = pf_client_core::profiles::waking_line("Kid");
    let leaving = l::lib_hold_leaving();
    let cancel = c::common_cancel();
    let rows: [Says; 11] = [
        (
            "waking",
            true,
            &l::dial_waking(HOST),
            &l::dial_waking_progress(12),
            vec![(back, cancel)],
        ),
        (
            "parked",
            false,
            &l::dial_wake_parked(HOST),
            l::dial_wake_parked_hint(),
            vec![(ok, c::common_retry()), (back, cancel)],
        ),
        (
            "asking",
            true,
            &l::dial_connecting_to(TITLE),
            l::dial_connecting_detail(),
            vec![(back, cancel)],
        ),
        ("seat", true, &kid, "", vec![(back, cancel)]),
        (
            "connecting",
            true,
            l::lib_hold_connecting(),
            "",
            vec![(back, cancel)],
        ),
        (
            "download",
            false,
            l::lib_hold_downloading(),
            leaving,
            vec![(back, cancel)],
        ),
        (
            "download, no total",
            false,
            l::lib_hold_downloading(),
            leaving,
            vec![(back, cancel)],
        ),
        (
            "starting",
            true,
            l::lib_hold_starting(),
            "",
            vec![(ok, l::lib_hold_show_stream())],
        ),
        (
            "window",
            true,
            l::lib_hold_waiting_window(),
            "",
            vec![(ok, l::lib_hold_show_stream())],
        ),
        ("failed, dial out", false, WHY, "", vec![(back, cancel)]),
        (
            "failed",
            false,
            WHY,
            "",
            vec![(ok, l::lib_hold_show_desktop())],
        ),
    ];
    let mut s = on_page(&d, &[0]);
    for ((name, raise), (of, spins, word, more, keys)) in STATES.into_iter().zip(rows) {
        assert_eq!(name, of);
        raise(&mut s);
        // The name is the page's own once it no longer flies.
        draw(&mut s, &d, &mut d.surface(), 60);
        {
            let shown = s.picture.shown();
            let shown = shown.as_ref().unwrap();
            assert!(
                shown.card.is_none(),
                "{name}: one card, on the title's page"
            );
            let wait = shown.wait.as_ref().expect(name);
            assert_eq!(wait.face.name, TITLE, "{name}");
            assert_eq!(
                (wait.state.spinner, wait.state.more.as_str()),
                (spins, more),
                "{name}"
            );
            assert!(
                wait.state.word.starts_with(word),
                "{name}: {}",
                wait.state.word
            );
            assert_eq!(
                wait.state.bar.is_some(),
                name.starts_with("download"),
                "{name}"
            );
            let named = |h: &Hint| (h.key, h.label.to_string());
            let said: Vec<_> = wait.keys.iter().map(named).collect();
            let keys: Vec<_> = keys.into_iter().map(|(k, w)| (k, w.to_string())).collect();
            assert_eq!(said, keys, "{name}");
        }
        let said = words(&mut s, &d);
        assert!(said.iter().any(|w| w == TITLE), "{name}: {said:?}");
        let host = said.iter().any(|w| w == HOST);
        assert_eq!(
            host,
            !word.contains(HOST)
                && !name.starts_with("failed")
                && !["asking", "seat"].contains(&name),
            "{name}: {said:?}"
        );
    }
}

/// B leaves the wait from each of its states, back to the page that it was started from.
#[test]
fn back_leaves_every_state() {
    let d = Dump::blind((1280, 800), None);
    let mut s = on_page(&d, &[]);
    for (name, raise) in STATES {
        raise(&mut s);
        draw(&mut s, &d, &mut d.surface(), 4);
        s.handle_menu(MenuEvent::Back);
        while s.take_action().is_some() {}
        assert!(s.takeover().is_none(), "{name}");
        s.in_stream = false;
        draw(&mut s, &d, &mut d.surface(), 4);
        assert!(s.picture.shown().as_ref().unwrap().wait.is_none(), "{name}");
        assert!(matches!(s.stack.last(), Some(Screen::Title(_))), "{name}");
    }
}

/// From Play to the stream the title's picture stands as it does on the page: no frame of any state on
/// the way is brighter or darker in it than the page or the wait, and none decodes it again. Only the
/// bar goes, with the tray under it.
#[test]
fn the_picture_stays_through_every_state() {
    // Over the words; beside the cover, where that stands on the page.
    let (rows, columns) = (120..360, 700..1280);
    for bare in [&[][..], &[0]] {
        let d = Dump::blind((1280, 800), None);
        let mut s = on_page(&d, bare);
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut frame = |s: &mut Shell| {
            draw(s, &d, &mut surface, 1);
            let pixels = surface.peek_pixels().unwrap();
            let all = pixels.pixels::<[u8; 4]>().unwrap();
            let part = rows
                .clone()
                .flat_map(|y| columns.clone().map(move |x| (x, y)));
            part.map(|(x, y)| all[y * 1280 + x]).collect::<Vec<_>>()
        };
        let (page, mut on_the_way, mut behind) = (frame(&mut s), Vec::new(), None);
        for (name, raise) in STATES {
            raise(&mut s);
            on_the_way
                .extend((0..12).map(|i| (format!("{name}, frame {i}, {bare:?}"), frame(&mut s))));
            let shown = s.picture.shown();
            let there = shown
                .as_ref()
                .unwrap()
                .wait
                .as_ref()
                .map(|w| w.face.behind.clone());
            assert!(
                behind.is_none() || behind == there,
                "{name}: another picture"
            );
            behind = there;
        }
        let wait = on_the_way.last().unwrap().1.clone();
        for (at, now) in on_the_way {
            let ends = page.iter().zip(&wait).zip(&now);
            let off = ends.flat_map(|((a, b), now)| {
                (0..3).map(move |c| {
                    let (low, high) = (a[c].min(b[c]), a[c].max(b[c]));
                    low.saturating_sub(now[c]).max(now[c].saturating_sub(high))
                })
            });
            let most = off.max().unwrap();
            assert!(most <= 2, "{at}: {most} of 255 off");
        }
    }
}

/// A launch that no page led to asks for the title's pictures itself, and the name stands where there
/// are none. The ground that the card before it left stays up meanwhile.
#[test]
fn a_wait_that_no_page_led_to_has_the_picture_too() {
    let d = Dump::blind((1280, 800), None);
    for (bare, wide) in [(&[][..], true), (&[0], false)] {
        let (mut s, _console) = on_home(&d, bare, false);
        s.field_up = 1.0;
        hold(&mut s, |_| {});
        draw(&mut s, &d, &mut d.surface(), 1);
        let first = |s: &Shell| s.picture.shown().as_ref().unwrap().wait.clone().unwrap();
        assert!(first(&s).ground == 1.0 && first(&s).up < 0.5);
        settle(&mut s, &d, &mut Pictures::default());
        let wait = first(&s);
        let sharp = matches!(wait.face.behind, crate::art::pictures::Behind::Picture(..));
        assert_eq!((sharp, wait.face.cover.is_none()), (wide, wide), "{bare:?}");
        assert!(wait.up > 0.999);
    }
}

/// On every side of a split window and on a phone, in the longest words, each line of a state ends
/// inside the screen.
#[test]
fn a_long_state_stays_on_its_screen() {
    for size in [(1280, 800), (640, 800), (1280, 400), (390, 844), (844, 390)] {
        let d = Dump::blind(size, Some(1.0));
        for bare in [&[][..], &[0]] {
            let mut s = on_page(&d, bare);
            for (name, raise) in STATES {
                s.hosts[0].name = "The old tower under the desk in the back room".into();
                raise(&mut s);
                draw(&mut s, &d, &mut d.surface(), 20);
                crate::textprobe::begin();
                draw(&mut s, &d, &mut d.surface(), 1);
                let runs = crate::textprobe::end();
                let bar = s.picture.place("download");
                assert_eq!(bar.is_some(), name.starts_with("download"), "{name}");
                let ends = bar.map_or(0.0, |bar| bar.right);
                assert!(ends < size.0 as f32, "{size:?}, {name}: the bar at {ends}");
                let top = runs.iter().map(|r| r.layer).max().unwrap();
                for r in runs.iter().filter(|r| r.layer == top && r.x1 > 0.0) {
                    let wide = r.box_w.map_or(r.x1 - r.x0, |w| w.min(r.x1 - r.x0));
                    let inside = r.x0 >= 0.0 && r.x0 + wide <= size.0 as f32 + 1.0;
                    assert!(
                        inside,
                        "{size:?}, {name}: {:?} at {}..{}",
                        r.text, r.x0, r.x1
                    );
                    assert!(r.y1 <= size.1 as f32, "{size:?}, {name}: {:?}", r.text);
                }
            }
        }
    }
}

/// The wait's states for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_wait() {
    let d = Dump::from_env((1280, 800));
    for (form, bare) in [("picture", &[][..]), ("cover", &[0])] {
        let mut s = on_page(&d, bare);
        for (name, raise) in STATES {
            raise(&mut s);
            let name = name.replace(", ", "-").replace(' ', "-");
            save(&mut s, &d, &format!("wait-{form}-{name}"));
        }
    }
}
