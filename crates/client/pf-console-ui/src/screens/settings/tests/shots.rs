//! Settings, Background and the pages and sheets they open, each over Home as a player sees it, the
//! lists with far more than fits: what a controller finds on every one of them, and their pictures.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_settings_pages` writes
//! them at `PF_DUMP_SIZE` (1280x800 when unset), on the palette of `PF_DUMP_GROUND`.

use super::*;
use crate::dump::Dump;
use crate::library::LibraryShared;
use crate::model::{AppUpdate, ConsoleBus, ConsoleShared, HostRow, UpdateHow, UpdateOffer};
use crate::screens::bind_preset::BindPreset;
use crate::screens::feel::FeelScreen;
use crate::screens::home::HomeScreen;
use crate::screens::key_combo_editor::KeyComboEditorScreen;
use crate::screens::key_row_editor;
use crate::screens::licenses::LicensesScreen;
use crate::screens::pin_hosts::PinHosts;
use crate::screens::preset::{self, Scope};
use crate::screens::prompt::{Prompt, Question};
use crate::screens::ring_editor::RingEditorScreen;
use crate::screens::shortcuts::{ShortcutRowScreen, ShortcutsScreen};
use crate::screens::style::{Part, StyleScreen};
use crate::screens::update::UpdateScreen;
use crate::screens::{Ctx, Outbox, Screen};
use crate::shell::{ConsoleOptions, Shell};
use crate::store::SnapshotStore;
use pf_client_core::shortcuts::Client;
use std::sync::Arc;

const DOWN: MenuEvent = MenuEvent::Move(MenuDir::Down);

/// Thirty hosts, the first ones paired.
fn many_hosts() -> Vec<HostRow> {
    let host = |i: usize| HostRow {
        paired: true,
        online: i % 3 != 0,
        ..HostRow::fixture(&format!("h{i}"), &format!("Workshop {}", i + 1))
    };
    (0..30).map(host).collect()
}

fn many_presets() -> Vec<PresetEntry> {
    let preset = |i: usize| PresetEntry::named(&format!("p{i}"), &format!("Evening {}", i + 1));
    (0..30).map(preset).collect()
}

fn offer() -> AppUpdate {
    AppUpdate {
        offer: Some(UpdateOffer {
            version: "1.2.0".into(),
            notes: (1..=14)
                .map(|i| format!("Change {i}: pairing is faster on a slow network."))
                .collect(),
            how: UpdateHow::Install,
            restarts_host: true,
        }),
        notice: true,
        ..AppUpdate::default()
    }
}

/// A page or a sheet, and the keys that lead to what its picture shows.
type Page = (&'static str, fn(&mut Ctx) -> Screen, &'static [MenuEvent]);

const PAGES: &[Page] = &[
    ("settings", |_| settings(RowId::Resolution), &[]),
    ("settings-home-layout", |_| settings(RowId::HomeLayout), &[]),
    ("background", |_| style(Part::Background), &[DOWN]),
    ("sounds", |_| style(Part::Sounds), &[]),
    ("preset", |_| Screen::PresetEdit(Hosted::of(edited())), &[]),
    (
        "pin-hosts",
        |_| Screen::PinHosts(Hosted::of(PinHosts::new("p1".into(), "Evening 2".into()))),
        &[DOWN; 12],
    ),
    (
        "bind-preset",
        |_| {
            let screen = BindPreset::new("h1".into(), "Workshop 2".into(), many_presets());
            Screen::BindPreset(Hosted::of(screen))
        },
        &[DOWN; 12],
    ),
    ("ring-editor", |_| ring(), &[]),
    ("ring-editor-rows", |_| ring(), &[DOWN, DOWN]),
    (
        "key-combo-editor",
        |_| {
            let screen = KeyComboEditorScreen::new(None, Scope::Global);
            Screen::KeyComboEditor(Hosted::of(screen))
        },
        &[],
    ),
    (
        "key-row-editor",
        |_| Screen::KeyRowEditor(Hosted::of(key_row_editor::tests::long())),
        &[DOWN],
    ),
    (
        "shortcuts",
        |ctx| Screen::Shortcuts(Hosted::of(ShortcutsScreen::new(ctx, Scope::Global))),
        &[DOWN],
    ),
    (
        "shortcut-row",
        |ctx| {
            let row = ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1);
            Screen::ShortcutRow(Hosted::of(row))
        },
        &[],
    ),
    ("feel", |_| Screen::Feel(Hosted::of(FeelScreen)), &[DOWN]),
    (
        "licences",
        |_| Screen::Licenses(Hosted::of(LicensesScreen::new(&mut Outbox::default()))),
        &[],
    ),
    (
        "preset-menu",
        |_| {
            let menu = preset::PresetMenu::new("p1".into(), "Evening 2".into());
            Screen::PresetMenu(Hosted::of(menu))
        },
        &[DOWN],
    ),
    (
        "preset-starter",
        |_| Screen::PresetStarter(Hosted::of(preset::PresetStarter)),
        &[],
    ),
    (
        "preset-name",
        |ctx| Screen::PresetName(Hosted::of(preset::PresetName::new(ctx.device))),
        &[],
    ),
    ("prompt", |_| Screen::Prompt(Hosted::of(asked())), &[]),
    (
        "prompt-reset",
        |_| Screen::Prompt(Hosted::of(Question::reset_settings())),
        &[DOWN],
    ),
    (
        "update",
        |_| Screen::Update(Hosted::of(UpdateScreen::default())),
        &[],
    ),
];

fn settings(row: RowId) -> Screen {
    Screen::Settings(Hosted::of(at(row, many_presets())))
}

fn style(part: Part) -> Screen {
    Screen::Style(Hosted::of(StyleScreen::at(part)))
}

fn ring() -> Screen {
    Screen::RingEditor(Hosted::of(RingEditorScreen::new(Scope::Global)))
}

fn edited() -> preset::PresetEdit {
    let over = SettingsOverlay {
        bitrate_kbps: Some(40_000),
        ..SettingsOverlay::default()
    };
    preset::PresetEdit::new("p1".into(), "Evening 2".into(), over)
}

fn asked() -> Question {
    Question::new(Prompt {
        id: "link".into(),
        title: "Open this link?".into(),
        message: "It connects to Workshop 2 as Mara.".into(),
        choices: vec!["Connect".into(), "Cancel".into()],
    })
}

/// A console on `page`, over Home, with that many hosts, presets and notes on an update.
fn over_home(d: &Dump, page: &Page) -> Shell {
    fake_home();
    let console = ConsoleShared::default();
    console.set_hosts(many_hosts());
    console.set_update(offer());
    let mut settings = Settings::default();
    d.ground(&mut settings);
    let store = Arc::new(SnapshotStore::new(settings.clone(), many_presets()));
    let mut opts = ConsoleOptions::desktop("deck".into(), false);
    opts.store = Some(store.clone());
    let library = LibraryShared::default();
    let top = page.1(&mut Ctx {
        store: &*store,
        ..Ctx::test(&mut settings, &library)
    });
    let stack = vec![Screen::Home(HomeScreen::new()), top];
    Shell::new(console, library, ConsoleBus::default(), opts, stack).unwrap()
}

/// A controller alone goes down every page to its end. Each stop shows the focus plate, whole, and
/// the legend names the way back. Back leaves, from a keyboard over the page too.
#[test]
fn a_controller_walks_every_page_and_gets_out() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (mut known, library) = (Settings::default(), LibraryShared::default());
    // A wide screen, a console's half of one, and a phone.
    for size in [(1280, 800), (640, 800), (390, 844)] {
        let d = Dump::blind(size, Some(1.0));
        for page in PAGES {
            let name = page.0;
            let mut s = over_home(&d, page);
            s.fake_clock = Some((0.0, 0.5));
            let mut surface = d.surface();
            let mut frame = |s: &mut Shell| {
                crate::render::frame_begins();
                for _ in 0..4 {
                    s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
                }
            };
            frame(&mut s);
            // What only reads has no focus: a step reads on.
            let reads = matches!(name, "licences" | "update");
            for step in 0..45 {
                let plates = crate::render::drawn();
                assert!(
                    reads || !plates.is_empty(),
                    "{name} {size:?}: no plate at {step}"
                );
                let cut = crate::render::cut_plates();
                assert!(cut.is_empty(), "{name} {size:?}: cut at {step}: {cut:?}");
                let hints = s
                    .top()
                    .unwrap()
                    .view()
                    .hints(&Ctx::test(&mut known, &library));
                assert!(
                    hints.iter().any(|h| h.key == HintKey::Back),
                    "{name} {size:?}: no way back at {step}"
                );
                s.handle_menu(DOWN);
                frame(&mut s);
            }
            for _ in 0..3 {
                if !matches!(s.top(), Some(Screen::Home(_))) {
                    s.handle_menu(MenuEvent::Back);
                    frame(&mut s);
                }
            }
            assert!(
                matches!(s.top(), Some(Screen::Home(_))),
                "{name} {size:?}: Back does not leave"
            );
        }
    }
}

#[test]
#[ignore]
fn dump_settings_pages() {
    let d = Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    for page in PAGES {
        let mut s = over_home(&d, page);
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        let mut surface = d.surface();
        let mut frames = |s: &mut Shell, n: usize| {
            for _ in 0..n {
                s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
            }
        };
        frames(&mut s, 40);
        for key in page.2 {
            s.handle_menu(*key);
            frames(&mut s, 30);
        }
        d.save(&mut surface, page.0);
    }
}
