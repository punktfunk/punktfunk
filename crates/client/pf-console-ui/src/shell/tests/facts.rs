//! The line of facts under a title's name, in the console.

use super::bar::draw;
use super::flights::on_games;
use super::home::settle;
use super::title::on_home;
use super::*;
use crate::screens::home::tests::gallery::{self, Pictures};
use crate::textprobe::{self, Run};

/// The words of the next frame.
fn words(s: &mut Shell, d: &Dump) -> Vec<Run> {
    textprobe::begin();
    draw(s, d, &mut d.surface(), 1);
    textprobe::end()
}

/// On a small side of a split window a line of facts has the leading ones that fit whole, in every
/// language, and none of them is cut. A title's name can be. In a window of the usual size all of them show.
#[test]
fn facts_stand_whole_or_not_at_all() {
    let small = [
        ((534, 450), Some(0.9)),
        ((534, 450), Some(0.75)),
        ((640, 400), Some(0.9)),
    ];
    let names: Vec<_> = gallery::games(&[]).into_iter().map(|g| g.title).collect();
    let mut wrong = Vec::new();
    for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            for (size, scale) in small {
                let d = Dump::blind(size, scale);
                let mut look = |s: &mut Shell, page: &str| {
                    for run in words(s, &d).iter().filter(|r| r.cut) {
                        let head = run.text.trim_end_matches('…');
                        if !names.iter().any(|name| name.starts_with(head)) {
                            wrong.push(format!("{lang} {size:?} {scale:?}, {page}: {}", run.text));
                        }
                    }
                };
                // The first title has a cover alone, and that of the next one opens.
                let (mut s, _console) = on_home(&d, &[0], false);
                look(&mut s, "a cover");
                s.handle_menu(MenuEvent::Move(MenuDir::Right));
                draw(&mut s, &d, &mut d.surface(), 40);
                look(&mut s, "an open cover");
                s.switch_tab(Tab::Games);
                draw(&mut s, &d, &mut d.surface(), 40);
                look(&mut s, "Games");
            }
        });
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));

    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_home(&d, &[], false);
    let all = words(&mut s, &d);
    for fact in ["Last played 2 h ago", "41 h total", "Action, Roguelike"] {
        assert!(all.iter().any(|r| r.text == fact && !r.cut), "{fact}");
    }
}

/// A fact that is longer than its page leaves no line and no gap: the name stands as low as over no facts
/// at all. In the line of large covers the ones before it stay.
#[test]
fn a_line_without_room_leaves_no_gap() {
    let d = Dump::blind((534, 450), Some(0.9));
    let long = "Adventure ".repeat(12).trim_end().to_owned();
    let (mut s, _console) = on_games(&d, &[], false);
    let mut foot = |genres: Vec<String>| {
        let mut games = gallery::games(&[]);
        for game in &mut games {
            (game.genres, game.stats, game.year) = (genres.clone(), None, None);
            game.art.logo = None;
        }
        s.library.set_games(&s.library.req(), games);
        s.handle_menu(MenuEvent::Tertiary);
        settle(&mut s, &d, &mut Pictures::default());
        let Some(Screen::Title(_)) = s.stack.last() else {
            panic!("a title's page is open");
        };
        let all = words(&mut s, &d);
        s.handle_menu(MenuEvent::Back);
        settle(&mut s, &d, &mut Pictures::default());
        assert!(!all.iter().any(|r| r.cut), "{all:?}");
        // The name is the largest there.
        let high = |r: &&Run| (r.on.height() * 10.0) as i32;
        all.iter().max_by_key(high).expect("a name").on.bottom
    };
    let none = foot(Vec::new());
    assert_eq!(foot(vec![long.clone()]), none);
    assert!(foot(vec!["Puzzle".into()]) < none - 10.0);

    let (mut s, _console) = on_games(&d, &[], true);
    let mut games = gallery::games(&[]);
    for game in &mut games {
        (game.platform, game.stats) = (Some(long.clone()), None);
    }
    s.library.set_games(&s.library.req(), games);
    settle(&mut s, &d, &mut Pictures::default());
    let all = words(&mut s, &d);
    assert!(all.iter().any(|r| r.text == "Steam"), "{all:?}");
}
