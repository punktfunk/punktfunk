use super::*;
use crate::screens::Nav;
use pf_client_core::profiles::{Seat, SeatState};
use pf_client_core::trust::Settings;

fn profile(id: &str, name: &str) -> ListedProfile {
    ListedProfile {
        id: id.into(),
        display_name: name.into(),
        ..Default::default()
    }
}

fn pick(id: &str, name: &str, remember: bool) -> ProfilePick {
    ProfilePick {
        id: id.into(),
        display_name: name.into(),
        remember,
        ..ProfilePick::default()
    }
}

fn host(saved: Option<ProfilePick>) -> HostRow {
    HostRow {
        profile: saved,
        ..HostRow::fixture("aa", "Desk")
    }
}

fn listed() -> Vec<ListedProfile> {
    vec![profile("own", "Ben"), profile("kid", "Kid")]
}

fn with_ctx<R>(hosts: &[HostRow], book: &ProfileBook, f: impl FnOnce(&mut Ctx) -> R) -> R {
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx {
        hosts,
        profiles: book,
        ..Ctx::test(&mut settings, &library)
    };
    f(&mut ctx)
}

fn press(s: &mut ProfilesScreen, ev: MenuEvent, hosts: &[HostRow]) -> Outbox {
    let mut fx = Outbox::default();
    with_ctx(hosts, &NO_PROFILES, |ctx| s.menu(ev, ctx, &mut fx));
    fx
}

/// The remembered pick leads and wears the ring; OK remembers the focused one and says so.
#[test]
fn switch_leads_with_the_remembered_pick_and_remembers_the_choice() {
    let s = ProfilesScreen::switch(&host(Some(pick("kid", "Kid", true))), &NO_PROFILES);
    let mut s = s.expect("a paired host");
    assert!(s.waiting());
    s.set_answer(ProfilesAnswer::Listed(listed()));
    assert_eq!(s.listed()[0].id, "kid");
    let say = with_ctx(&[], &NO_PROFILES, |ctx| s.announcement(ctx));
    assert_eq!(say.as_deref(), Some("Kid, selected"));
    s.focus = Focus::Face(1);
    let fx = press(&mut s, MenuEvent::Confirm, &[]);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "aa".into(),
            profile: Some(pick("own", "Ben", true)),
        }]
    );
    assert!(fx.connect.is_none());
    assert_eq!(fx.toast.as_deref(), Some("Playing as Ben on Desk"));
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// Ask every time follows the circles, is current while nothing is remembered, and forgets
/// a saved pick.
#[test]
fn ask_every_time_forgets_the_pick() {
    let book = ProfileBook::with("aa", listed());
    let mut s = ProfilesScreen::switch(&host(Some(pick("kid", "Kid", false))), &book).unwrap();
    assert!(!s.waiting(), "the book's list shows at once");
    assert_eq!(
        s.listed()[0].id,
        "own",
        "an unremembered pick does not lead"
    );
    s.focus = Focus::Face(2);
    let say = with_ctx(&[], &book, |ctx| s.announcement(ctx));
    assert_eq!(say.as_deref(), Some("Always ask, selected"));
    let fx = press(&mut s, MenuEvent::Confirm, &[]);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "aa".into(),
            profile: None,
        }]
    );
    assert_eq!(
        fx.toast.as_deref(),
        Some("Desk asks who's playing each time")
    );
}

/// Before a connect, OK plays as the pick. Remember is off until turned on; off, nothing is
/// saved and an old pick is cleared.
#[test]
fn a_pick_continues_the_waiting_connect_remembered_only_when_asked() {
    for remember in [false, true] {
        let h = host(Some(pick("gone", "Kid", true)));
        let intent = ConnectIntent::to_host(&h, None);
        let ask = intent.ask.clone().expect("a paired card asks");
        let mut s = ProfilesScreen::before(intent, ask, listed(), Some("Kid".into()), None);
        assert_eq!(s.line().as_deref(), Some("Kid is no longer on this host."));
        if remember {
            s.focus = Focus::Remember;
            let fx = press(&mut s, MenuEvent::Confirm, &[]);
            assert!(
                fx.nav.is_none() && fx.connect.is_none(),
                "the switch only flips"
            );
            s.focus = Focus::Face(0);
        }
        let fx = press(&mut s, MenuEvent::Confirm, &[]);
        let go = fx.connect.expect("the connect goes on");
        assert_eq!(go.profile.as_deref(), Some("own"));
        assert!(go.ask.is_none());
        assert!(fx.toast.is_none());
        let saved = remember.then(|| pick("own", "Ben", true));
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetProfile {
                key: "aa".into(),
                profile: saved,
            }],
            "remember = {remember}"
        );
    }
}

/// Nothing saved and Remember off: the pick plays and nothing is written.
#[test]
fn an_unremembered_pick_writes_nothing() {
    let h = host(None);
    let intent = ConnectIntent::to_host(&h, None);
    let ask = intent.ask.clone().unwrap();
    let mut s = ProfilesScreen::before(intent, ask, listed(), None, Some("kid".into()));
    assert_eq!(s.listed()[0].id, "kid", "the lead goes first");
    let say = with_ctx(&[], &NO_PROFILES, |ctx| s.announcement(ctx));
    assert_eq!(say.as_deref(), Some("Kid"), "no ring before a connect");
    let fx = press(&mut s, MenuEvent::Confirm, &[]);
    assert!(fx.cmds.is_empty());
    assert_eq!(fx.connect.and_then(|c| c.profile).as_deref(), Some("kid"));
}

/// Back keeps the saved pick and drops a waiting connect.
#[test]
fn back_saves_nothing() {
    let h = host(None);
    let intent = ConnectIntent::to_host(&h, None);
    let ask = intent.ask.clone().unwrap();
    let mut s = ProfilesScreen::before(intent, ask, listed(), None, None);
    let fx = press(&mut s, MenuEvent::Back, &[]);
    assert!(fx.cmds.is_empty() && fx.connect.is_none());
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// The one line under a card is the shared core's; an empty, lone or missing list says so.
#[test]
fn notes_and_empty_states_read_as_one_line() {
    let mut s = ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    let busy = ListedProfile {
        seat: Some(Seat {
            state: SeatState::Occupied,
            occupant: Some("Ben's Apple TV".into()),
            ..Default::default()
        }),
        ..profile("kid", "Kid")
    };
    s.set_answer(ProfilesAnswer::Listed(vec![busy, profile("own", "Ben")]));
    let say = with_ctx(&[], &NO_PROFILES, |ctx| s.announcement(ctx));
    assert_eq!(say.as_deref(), Some("Kid, In use by Ben's Apple TV"));
    s.set_answer(ProfilesAnswer::Listed(vec![profile("own", "Ben")]));
    assert_eq!(s.line().as_deref(), Some("Everyone on Desk plays as Ben."));
    s.set_answer(ProfilesAnswer::NoProfiles);
    assert_eq!(s.line().as_deref(), Some(pf_l10n::client::profile_none()));
    let fx = press(&mut s, MenuEvent::Confirm, &[]);
    assert!(fx.cmds.is_empty(), "nothing to pick");
    s.set_answer(ProfilesAnswer::Failed("the host refused it (500)".into()));
    assert_eq!(
        s.line().as_deref(),
        Some("Couldn't load the profiles \u{2014} the host refused it (500)")
    );
}

/// A host that did not answer offers Retry, and OK on it asks the host again and waits.
#[test]
fn a_failed_answer_offers_retry() {
    let h = host(None);
    let hosts = [h.clone()];
    let mut s = ProfilesScreen::switch(&h, &NO_PROFILES).unwrap();
    s.set_answer(ProfilesAnswer::Failed("the host isn't answering".into()));
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((900, 700)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 900.0, 700.0);
    with_ctx(&hosts, &NO_PROFILES, |ctx| {
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        let ok = s.hints(ctx).into_iter().find(|h| h.key == HintKey::Confirm);
        assert_eq!(ok.map(|h| h.label).as_deref(), Some("Retry"));
    });
    let fx = press(&mut s, MenuEvent::Confirm, &hosts);
    assert_eq!(fx.cmds, vec![ProfilesScreen::fetch(&h)]);
    assert!(s.waiting());
}

#[test]
fn an_unpaired_card_has_no_profiles_to_switch() {
    let h = HostRow {
        paired: false,
        ..host(None)
    };
    assert!(ProfilesScreen::switch(&h, &NO_PROFILES).is_none());
}

/// The Games tab's chooser: focus starts on the shelf's host; another host's circles come
/// from the book or a fetch; OK on a host shows its games; a circle remembers and shows.
#[test]
fn the_games_chooser_follows_the_focused_host() {
    let desk = host(None);
    let attic = HostRow {
        addr: "10.0.0.7".into(),
        ..HostRow::fixture("bb", "Attic")
    };
    let hosts = [desk.clone(), attic.clone()];
    let book = ProfileBook::with("aa", listed());
    let mut s = ProfilesScreen::games(&desk, &hosts, &book);
    assert_eq!(s.title(), "Host and profile");
    assert_eq!(s.focus, Focus::Host(0));
    assert_eq!(s.faces().len(), 2);
    let mut fx = Outbox::default();
    with_ctx(&hosts, &book, |ctx| {
        s.focus_on(Focus::Host(1), ctx, &mut fx)
    });
    assert!(s.waiting(), "Attic is not in the book");
    assert_eq!(fx.cmds, vec![ProfilesScreen::fetch(&attic)]);
    s.set_answer(ProfilesAnswer::Listed(vec![
        profile("x", "Xan"),
        profile("y", "Yu"),
    ]));
    s.focus = Focus::Face(1);
    let mut fx = Outbox::default();
    with_ctx(&hosts, &book, |ctx| {
        s.menu(MenuEvent::Confirm, ctx, &mut fx)
    });
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "bb".into(),
            profile: Some(pick("y", "Yu", true)),
        }]
    );
    assert_eq!(fx.shelf.map(|h| h.key).as_deref(), Some("bb"));

    let mut s = ProfilesScreen::games(&desk, &hosts, &book);
    s.focus = Focus::Host(1);
    let mut fx = Outbox::default();
    with_ctx(&hosts, &book, |ctx| {
        s.menu(MenuEvent::Confirm, ctx, &mut fx)
    });
    assert!(fx.cmds.is_empty());
    assert_eq!(fx.shelf.map(|h| h.key).as_deref(), Some("bb"));
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// A shell that never asks: the Games chooser shows its hosts and waits on no list, and a
/// remembered pick offers no switch.
#[test]
fn a_shell_that_never_asks_never_waits_on_profiles() {
    let desk = host(Some(pick("kid", "Kid", true)));
    let attic = HostRow {
        addr: "10.0.0.7".into(),
        ..HostRow::fixture("bb", "Attic")
    };
    let hosts = [desk.clone(), attic];
    let book = ProfileBook::new(false);
    assert!(!book.choice(&desk));
    let mut fx = Outbox::default();
    let Screen::Profiles(mut s) =
        ProfilesScreen::games(&desk, &hosts, &book).opened(&desk, &mut fx)
    else {
        unreachable!()
    };
    assert!(!s.waiting());
    assert_eq!(s.line(), None);
    with_ctx(&hosts, &book, |ctx| {
        s.focus_on(Focus::Host(1), ctx, &mut fx)
    });
    assert!(!s.waiting());
    assert!(fx.cmds.is_empty(), "{:?}", fx.cmds);
}

/// The circles stop at their grid's top: a circle scrolled up past it is not drawn, and a
/// hover or a press where it was laid out moves nothing.
#[test]
fn a_circle_scrolled_out_of_view_takes_no_pointer() {
    let names: Vec<String> = (0..30).map(|i| format!("P{i}")).collect();
    let many: Vec<ListedProfile> = names.iter().map(|n| profile(n, n)).collect();
    let book = ProfileBook::with("aa", many);
    let mut s = ProfilesScreen::switch(&host(None), &book).unwrap();
    let last = Focus::Face(29);
    s.focus = last;
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((900, 1200)).unwrap();
    let rect = Rect::from_xywh(0.0, 800.0, 900.0, 300.0);
    with_ctx(&[], &book, |ctx| {
        for _ in 0..120 {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        }
        let hidden = (0..29)
            .filter_map(|i| s.tree.rect(card_id(i)))
            .find(|r| r.top >= 0.0 && r.bottom < rect.top)
            .expect("a circle laid out above the grid");
        let mut fx = Outbox::default();
        for kind in [PointerKind::Move, PointerKind::Press] {
            let p = Pointer {
                x: f64::from(hidden.center_x()),
                y: f64::from(hidden.center_y()),
                kind,
            };
            assert!(!s.pointer(p, ctx, &mut fx), "{kind:?}");
        }
    });
    assert_eq!(s.focus, last);
}

/// In a 444 dp side (270 dp between the bands) a circle's name and note end above
/// Remember's switch: the faces shrink instead.
#[test]
fn a_short_side_keeps_the_captions_above_remember() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((711, 400)).unwrap();
    let rect = Rect::from_xywh(0.0, 88.0, 711.0, 270.0);
    let h = host(None);
    let intent = ConnectIntent::to_host(&h, None);
    let ask = intent.ask.clone().unwrap();
    let mut s = ProfilesScreen::before(intent, ask, listed(), None, None);
    with_ctx(&[], &NO_PROFILES, |ctx| {
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx)
    });
    let face = s.tree.rect(card_id(0)).expect("a circle");
    let switch = s.tree.rect(remember_id()).expect("the switch");
    let caption = face.bottom + 14.0 + 52.0;
    assert!(caption <= switch.top, "{caption} over {}", switch.top);
    assert!(face.width() < 132.0, "the face gave way: {}", face.width());
}

/// In a side 640 dp wide the circles take three rows: every face with its caption stands
/// above Remember's switch, so none is cut and the grid does not scroll.
#[test]
fn a_narrow_side_keeps_every_row_above_remember() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 88.0, 640.0, 626.0);
    let names = ["Ben", "Kid", "Anna", "Mia", "Leo"];
    let five: Vec<ListedProfile> = names.iter().map(|n| profile(n, n)).collect();
    let h = host(None);
    let intent = ConnectIntent::to_host(&h, None);
    let ask = intent.ask.clone().unwrap();
    let mut s = ProfilesScreen::before(intent, ask, five, None, None);
    with_ctx(&[], &NO_PROFILES, |ctx| {
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx)
    });
    let switch = s.tree.rect(remember_id()).expect("the switch");
    let faces: Vec<Rect> = (0..6).filter_map(|i| s.tree.rect(card_id(i))).collect();
    assert!(faces.len() >= 5, "a circle each: {faces:?}");
    assert!(
        faces.last().unwrap().top > faces[0].bottom,
        "more than one row"
    );
    for f in &faces {
        assert!(f.top >= rect.top, "{f:?} runs over the grid's top");
        assert!(f.bottom + 66.0 <= switch.top, "{f:?} over {}", switch.top);
        assert!(f.width() >= 66.0, "under the floor: {f:?}");
    }
}

/// Remember's switch glides as a row's does: part way after a frame, on once it lands, and
/// on at once under Reduce Motion.
#[test]
fn the_remember_switch_glides_unless_motion_is_reduced() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((900, 700)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 900.0, 700.0);
    for reduce in [false, true] {
        let h = host(None);
        let intent = ConnectIntent::to_host(&h, None);
        let ask = intent.ask.clone().unwrap();
        let mut s = ProfilesScreen::before(intent, ask, listed(), None, None);
        s.focus = Focus::Remember;
        press(&mut s, MenuEvent::Confirm, &[]);
        let ui = Frame {
            reduce_motion: reduce,
            ..Frame::default()
        };
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            ui: &ui,
            ..Ctx::test(&mut settings, &library)
        };
        let mut frame = |s: &mut ProfilesScreen| {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            s.knob
        };
        let first = frame(&mut s);
        match reduce {
            true => assert_eq!(first, 1.0, "no glide under Reduce Motion"),
            false => assert!(first > 0.0 && first < 1.0, "part way: {first}"),
        }
        let last = (0..60).fold(first, |_, _| frame(&mut s));
        assert_eq!(last, 1.0, "lands on");
    }
}

/// The book learns lists and drops an ask once answered; a failure keeps the last list.
#[test]
fn the_book_learns_and_keeps_what_it_knew() {
    let mut book = ProfileBook::default();
    assert!(book.ask("aa"));
    assert!(!book.ask("aa"), "one ask at a time");
    book.learn("aa", &ProfilesAnswer::Listed(listed()));
    assert!(book.asked().is_empty());
    book.learn("aa", &ProfilesAnswer::Failed("down".into()));
    assert_eq!(book.listed("aa").map(<[_]>::len), Some(2));
    assert!(book.choice(&host(None)));
    book.learn("aa", &ProfilesAnswer::NoProfiles);
    assert!(!book.choice(&host(None)));
    assert!(book.choice(&host(Some(pick("kid", "Kid", true)))));
}

/// Ignored eyeball dump of this area's screens with nothing to list or nothing yet: Who plays
/// loading, failed and with no profiles, a default preset with no presets, a pin with no saved
/// host, the input test before a press and the licences before the host's arrive. Each stands
/// over Home at `PF_DUMP_SIZE` (1280x800 when unset) and `PF_DUMP_SCALE`.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_people_states`.
#[test]
#[ignore]
fn dump_people_states() {
    use crate::model::{ConsoleBus, ConsoleShared};
    use crate::screens::bind_preset::BindPreset;
    use crate::screens::pin_hosts::PinHosts;
    use crate::shell::{ConsoleOptions, Shell};
    let d = crate::dump::Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    crate::screens::settings::tests::fake_home();
    let shoot = |hosts: Vec<HostRow>, top: Screen, name: &str| {
        let console = ConsoleShared::default();
        console.set_hosts(hosts);
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        let store = crate::store::SnapshotStore::new(Settings::default(), Vec::new());
        opts.store = Some(std::sync::Arc::new(store));
        let library = crate::library::LibraryShared::default();
        let stack = vec![Screen::Home(crate::screens::home::HomeScreen::new()), top];
        let mut s = Shell::new(console, library, ConsoleBus::default(), opts, stack).unwrap();
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        let mut surface = d.surface();
        for _ in 0..40 {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        }
        d.save(&mut surface, name);
    };
    let desk = || vec![host(None)];
    let who = || ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    shoot(desk(), Screen::Profiles(who()), "12e-profiles-loading");
    let mut failed = who();
    failed.set_answer(ProfilesAnswer::Failed("the host isn't answering".into()));
    shoot(desk(), Screen::Profiles(failed), "12f-profiles-failed");
    let mut none = who();
    none.set_answer(ProfilesAnswer::NoProfiles);
    shoot(desk(), Screen::Profiles(none), "12g-profiles-none");
    let bind = BindPreset::new("aa".into(), "Desk".into(), Vec::new());
    let bind = crate::view::Hosted::of(bind);
    shoot(desk(), Screen::BindPreset(bind), "15-bind-preset-empty");
    let pin = crate::view::Hosted::of(PinHosts::new("p1".into(), "Work".into()));
    shoot(Vec::new(), Screen::PinHosts(pin), "16-pin-hosts-empty");
    let test = crate::screens::input_test::InputTestScreen::new("7", Default::default());
    let test = crate::view::Hosted::of(test);
    shoot(desk(), Screen::InputTest(test), "17-input-test");
    let licenses = crate::screens::licenses::LicensesScreen::new(&mut Outbox::default());
    let licenses = crate::view::Hosted::of(licenses);
    shoot(desk(), Screen::Licenses(licenses), "18-licenses");
}

/// Down from the first row of faces walks every row of faces before it reaches Remember, also
/// where the grid shows one row and the rest lie hidden past its foot: 3 to 8 profiles at
/// 444, 500 and 600 dp, a line over the circles taking its room.
#[test]
fn down_walks_every_row_of_faces_before_remember() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((960, 540)).unwrap();
    for (w, h) in [(640.0f32, 400.0f32), (534.0, 450.0), (960.0, 540.0)] {
        for n in 3..=8 {
            let k = crate::theme::SIDE_FLOOR;
            let kf = k as f32;
            let rect = Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf);
            let names = ["Ben", "Mia", "Kid", "Guest", "Ana", "Leo", "Ida", "Max"];
            let some = names[..n].iter().map(|m| profile(m, m)).collect();
            let hh = host(None);
            let intent = ConnectIntent::to_host(&hh, None);
            let ask = intent.ask.clone().unwrap();
            let mut s = ProfilesScreen::before(intent, ask, some, Some("Theo".into()), None);
            let mut draw = |s: &mut ProfilesScreen| {
                for _ in 0..30 {
                    with_ctx(&[], &NO_PROFILES, |ctx| {
                        s.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, ctx)
                    });
                }
            };
            draw(&mut s);
            let row_of =
                |s: &ProfilesScreen, i: usize| s.tree.rect(card_id(i)).map(|r| r.top as i32);
            let mut tops: Vec<i32> = (0..n).filter_map(|i| row_of(&s, i)).collect();
            tops.dedup();
            let mut seen = Vec::new();
            for _ in 0..tops.len() + 1 {
                if let Focus::Face(i) = s.focus {
                    seen.push(row_of(&s, i));
                }
                press(&mut s, MenuEvent::Move(MenuDir::Down), &[]);
                draw(&mut s);
            }
            assert_eq!(s.focus, Focus::Remember, "{h} with {n}: {seen:?}");
            assert_eq!(
                seen.len(),
                tops.len(),
                "{h} with {n}: rows {tops:?}, walked {seen:?}"
            );
        }
    }
}

/// While a row of faces lies hidden past an end of the grid, a face of the next row shows part
/// drawn at that end: 3 to 8 profiles in the two narrow sides at 444, 500 and 600 dp, with and
/// without a line over the circles, resting on the first face and on the last.
#[test]
fn a_hidden_row_of_faces_peeks_at_its_end() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 540)).unwrap();
    let k = crate::theme::SIDE_FLOOR;
    let kf = k as f32;
    let names = ["Ben", "Mia", "Kid", "Guest", "Ana", "Leo", "Ida", "Max"];
    for (w, h) in [640.0f32, 534.0]
        .into_iter()
        .flat_map(|w| [400.0, 450.0, 540.0].map(|h| (w, h)))
    {
        for (n, gone) in (3..=8).flat_map(|n| [(n, None), (n, Some("Theo".to_string()))]) {
            let rect = Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf);
            let some = names[..n].iter().map(|m| profile(m, m)).collect();
            let hh = host(None);
            let intent = ConnectIntent::to_host(&hh, None);
            let ask = intent.ask.clone().unwrap();
            let mut s = ProfilesScreen::before(intent, ask, some, gone.clone(), None);
            for (end, focus) in [("foot", 0), ("top", n - 1)] {
                s.focus = Focus::Face(focus);
                for _ in 0..90 {
                    with_ctx(&[], &NO_PROFILES, |ctx| {
                        s.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, ctx)
                    });
                }
                let at = format!("{w}x{h}, {n} faces, {gone:?}, at the {end}");
                let view = s.tree.visible(Id::new(GRID, 0)).expect("the grid");
                let faces: Vec<Rect> = (0..n).filter_map(|i| s.tree.rect(card_id(i))).collect();
                // A row's span: its circle and the caption under it.
                let span = |f: &Rect| (f.top, f.bottom + ((14.0 + 52.0) * k) as f32);
                let seen = |f: &Rect| {
                    let (a, b) = span(f);
                    (b.min(view.bottom) - a.max(view.top)).max(0.0) / (b - a)
                };
                let past = |f: &Rect| match end {
                    "foot" => span(f).0 >= view.bottom,
                    _ => span(f).1 <= view.top,
                };
                if faces.iter().any(past) {
                    let part = faces.iter().any(|f| (0.05..0.99).contains(&seen(f)));
                    let shares: Vec<f32> = faces.iter().map(seen).collect();
                    assert!(part, "{at}: a row hides with none part drawn: {shares:?}");
                }
                for f in &faces {
                    assert!(
                        f.width() >= (FACE * k / 2.0) as f32 - 0.5,
                        "{at}: under the floor"
                    );
                }
            }
        }
    }
}

/// Where the grid rests: on a face, that face's whole cell stands clear of the fading ends; on
/// Remember, the grid rests on its end, the last row whole and clear of Remember's plate, and
/// a caption of a part-hidden row shows only inside the fading end. 3 to 8 profiles at 444,
/// 500 and 600 dp, with and without a line over the circles.
#[test]
fn the_grid_rests_with_the_focused_cell_whole() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((960, 540)).unwrap();
    let k = crate::theme::SIDE_FLOOR;
    let kf = k as f32;
    let names = ["Ben", "Mia", "Kid", "Guest", "Ana", "Leo", "Ida", "Max"];
    // Remember's plate: its outset, and its shadow's reach above it (blur less offset).
    let plate = (crate::el::PLATE_OUTSET + 14.0) * kf;
    for (w, h) in [(640.0f32, 400.0f32), (534.0, 450.0), (960.0, 540.0)] {
        for (n, gone) in (3..=8).flat_map(|n| [(n, None), (n, Some("Theo".to_string()))]) {
            let rect = Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf);
            let some = names[..n].iter().map(|m| profile(m, m)).collect();
            let hh = host(None);
            let intent = ConnectIntent::to_host(&hh, None);
            let ask = intent.ask.clone().unwrap();
            let mut s = ProfilesScreen::before(intent, ask, some, gone.clone(), None);
            let mut rest = |s: &mut ProfilesScreen, f: Focus| {
                s.focus = f;
                for _ in 0..90 {
                    with_ctx(&[], &NO_PROFILES, |ctx| {
                        s.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, ctx)
                    });
                }
            };
            // A cell's ink: its circle, then its name and its note, whose baseline lies 42 dp
            // down the caption and whose descent is under a third of its 14 dp.
            let cell = |f: Rect| (f.top, f.bottom + ((14.0 + 42.0 + 14.0 / 3.0) * k) as f32);
            let caption = |f: Rect| (f.bottom + (14.0 * k) as f32, cell(f).1);
            // Remember last, reached from the first face.
            let walk = (0..n)
                .map(Focus::Face)
                .chain([Focus::Face(0), Focus::Remember]);
            for focus in walk {
                let at = format!("{w}x{h}, {n} faces, {gone:?}");
                rest(&mut s, focus);
                let grid = Id::new(GRID, 0);
                let view = s.tree.visible(grid).expect("the grid");
                let faces: Vec<Rect> = (0..n).filter_map(|j| s.tree.rect(card_id(j))).collect();
                let (top, foot) = (view.top + s.fades.0, view.bottom - s.fades.1);
                if let Focus::Face(i) = focus {
                    let (a, b) = cell(faces[i]);
                    assert!(
                        a >= top - 0.5 && b <= foot + 0.5,
                        "{at}: face {i} spans {a}..{b}, clear {top}..{foot}"
                    );
                    continue;
                }
                let r = s.tree.rect(remember_id()).expect("Remember");
                let low = faces.iter().map(|f| f.top).fold(0.0, f32::max);
                for f in faces.iter().filter(|f| f.top >= low - 0.5) {
                    let (a, b) = cell(*f);
                    assert!(
                        a >= top - 0.5 && b <= foot + 0.5 && b <= r.top - plate + 0.5,
                        "{at}, on Remember: the last row spans {a}..{b}, clear {top}..{foot}, \
                         plate from {}",
                        r.top - plate
                    );
                }
                for f in faces.iter() {
                    let (a, b) = cell(*f);
                    if a >= view.top - 0.5 && b <= view.bottom + 0.5 {
                        continue;
                    }
                    let (ca, cb) = caption(*f);
                    let (ca, cb) = (ca.max(view.top), cb.min(view.bottom));
                    let soft_top = view.top + s.fades.0;
                    let soft_foot = view.bottom - s.fades.1;
                    assert!(
                        cb <= ca || cb <= soft_top + 0.5 || ca >= soft_foot - 0.5,
                        "{at}, on Remember: a part-hidden caption shows at {ca}..{cb}, \
                         fading only above {soft_top} and below {soft_foot}"
                    );
                }
            }
        }
    }
}
