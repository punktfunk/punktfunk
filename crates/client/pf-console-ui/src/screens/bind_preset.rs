//! Bind the preset a plain A-press on a saved host connects with
//! (`KnownHost::preset_id`). Reached from the host tile's Options menu.
//!
//! Choosing emits [`ConsoleCmd::BindPreset`]; the checkmark is read back from
//! the host row, never stored here. Pinning is the sibling (`pin_hosts.rs`):
//! a pin adds a card, this changes what the primary tile itself does.
//!
//! [`BindPreset`] is the screen's state, and [`BindPreset::step`] the one place it acts.
//! [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::{Ctx, Outbox, ScreenState};
use crate::store::PresetEntry;
use pf_client_core::menu_nav::MenuPulse;
use std::borrow::Cow;

mod view;

/// The title this screen binds for. Absent = the host's own default.
pub(crate) struct GameSubject {
    pub id: String,
    pub title: String,
}

pub(crate) struct BindPreset {
    /// Host primary key (fingerprint or `addr:port`), never a pinned-card composite.
    host_key: String,
    host_name: String,
    /// Catalog snapshot at construction; it is not refreshed while the screen is open.
    presets: Vec<PresetEntry>,
    /// Set when the menu was raised on a title rather than the host tile. Same catalog
    /// and same radio behaviour either way — only the binding it writes differs.
    game: Option<GameSubject>,
}

pub(crate) enum Msg {
    /// OK on a row: 0 is no preset, the rest are the catalog's.
    Choose(usize),
}

impl BindPreset {
    pub(crate) fn new(
        host_key: String,
        host_name: String,
        presets: Vec<PresetEntry>,
    ) -> BindPreset {
        BindPreset {
            host_key,
            host_name,
            presets,
            game: None,
        }
    }

    /// The same screen bound to one title instead of the host tile.
    pub(crate) fn for_game(
        host_key: String,
        host_name: String,
        game: GameSubject,
        presets: Vec<PresetEntry>,
    ) -> BindPreset {
        BindPreset {
            game: Some(game),
            ..BindPreset::new(host_key, host_name, presets)
        }
    }

    pub(crate) fn host_name(&self) -> &str {
        &self.host_name
    }

    /// Read from the model, never remembered: the row's chip and its `game_presets`
    /// ARE the state, so the checkmark cannot disagree with what the carousel shows.
    fn bound(&self, ctx: &Ctx) -> Option<String> {
        let row = ctx.hosts.iter().find(|r| r.key == self.host_key)?;
        match &self.game {
            Some(g) => row.game_presets.get(&g.id).cloned(),
            None => row.bound_preset.as_ref().map(|p| p.id.clone()),
        }
    }
}

impl ScreenState for BindPreset {
    type Msg = Msg;

    /// Radio, not toggle: re-selecting the bound row is a boundary.
    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Msg::Choose(i) = msg;
        let choice = i.checked_sub(1).map(|i| self.presets[i].id.clone());
        if self.bound(ctx) == choice {
            return Some(MenuPulse::Boundary);
        }
        fx.cmds.push(ConsoleCmd::BindPreset {
            key: self.host_key.clone(),
            game: self.game.as_ref().map(|g| g.id.clone()),
            preset_id: choice,
        });
        Some(MenuPulse::Confirm)
    }

    /// Stack title: the subject the user picked is the one named.
    fn title(&self) -> String {
        match &self.game {
            Some(g) => pf_l10n::console::console_preset_bind_title_game(&g.title),
            None => pf_l10n::console::console_preset_bind_title_host(self.host_name()),
        }
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        let verb = if self.game.is_some() {
            pf_l10n::console::console_hint_use_for_title()
        } else {
            pf_l10n::console::console_hint_set_default()
        };
        vec![Hint::new(HintKey::Confirm, verb), done]
    }

    /// The explainer under the list; with no presets, where to make one.
    fn foot(&self, _ctx: &Ctx) -> Option<Cow<'static, str>> {
        Some(if self.presets.is_empty() {
            pf_l10n::console::console_preset_bind_empty().into()
        } else if self.game.is_some() {
            pf_l10n::console::console_preset_bind_game_hint().into()
        } else {
            pf_l10n::client::preset_bind_host_hint().into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::view::rows;
    use super::*;
    use crate::model::{HostRow, PresetChip};
    use crate::render::Work;
    use crate::screens::ScreenView;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use pf_client_core::trust::Settings;
    use skia_safe::Rect;

    fn host(bound: Option<&str>) -> HostRow {
        HostRow {
            bound_preset: bound.map(|id| PresetChip {
                id: id.into(),
                name: "Work".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..HostRow::fixture("aa", "Desk")
        }
    }

    fn screen() -> Hosted<BindPreset> {
        Hosted::of(BindPreset::new(
            "aa".into(),
            "Desk".into(),
            vec![
                PresetEntry::named("p1", "Work"),
                PresetEntry::named("p2", "Game"),
            ],
        ))
    }

    #[test]
    fn choosing_a_preset_binds_and_no_default_clears() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [host(Some("p1"))];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = screen();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::BindPreset {
                key: "aa".into(),
                game: None,
                preset_id: Some("p2".into()),
            }]
        );
        assert!(matches!(pulse, Some(MenuPulse::Confirm)));

        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Up), &mut ctx, &mut fx);
        s.menu(MenuEvent::Move(MenuDir::Up), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::BindPreset {
                key: "aa".into(),
                game: None,
                preset_id: None,
            }]
        );
    }

    #[test]
    fn re_choosing_the_current_binding_is_a_boundary_not_a_command() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [host(Some("p1"))];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = screen();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty());
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));

        let hosts = [host(None)];
        let mut settings = Settings::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = screen();
        let mut fx = Outbox::default();
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty());
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    }

    /// With no presets the list still shows its one row, so what OK does is on screen: a host
    /// bound to a preset that is gone has no default, and OK clears the binding.
    #[test]
    fn no_presets_still_shows_the_row_ok_acts_on() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [host(Some("gone"))];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = Hosted::of(BindPreset::new("aa".into(), "Desk".into(), Vec::new()));
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 800.0, 600.0);
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        assert!(s.tree().target_rect(0).is_some(), "the row is drawn");
        let verbs = s.hints(&ctx);
        assert!(
            verbs.iter().any(|h| h.key == HintKey::Confirm),
            "a verb for OK"
        );
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::BindPreset {
                key: "aa".into(),
                game: None,
                preset_id: None,
            }]
        );
    }

    /// A title bound to a preset that is gone launches with the host's default, so that row is
    /// the one marked in use.
    #[test]
    fn a_title_whose_preset_is_gone_marks_the_hosts_default() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut row = host(Some("p1"));
        row.game_presets.insert("halo".into(), "gone".into());
        let hosts = [row];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let game = GameSubject {
            id: "halo".into(),
            title: "Halo".into(),
        };
        let presets = vec![
            PresetEntry::named("p1", "Work"),
            PresetEntry::named("p2", "Game"),
        ];
        let mut s = Hosted::of(BindPreset::for_game(
            "aa".into(),
            "Desk".into(),
            game,
            presets,
        ));
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 800.0, 600.0);
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        let marked = format!(
            "{}, {}",
            pf_l10n::console::console_preset_bind_host_default(),
            pf_l10n::console::console_preset_bind_in_use()
        );
        assert_eq!(s.announcement(&ctx), Some(marked));
    }

    /// Raised on a title: the command names the game, the checkmark comes from
    /// `game_presets` (not the host's chip), and re-choosing it is still a boundary.
    #[test]
    fn a_title_binds_its_own_preset_and_reads_its_own_checkmark() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        // Host bound to p1, title already bound to p2 — the two must not be confused.
        let mut row = host(Some("p1"));
        row.game_presets
            .insert("halo".to_string(), "p2".to_string());
        let hosts = [row];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = Hosted::of(BindPreset::for_game(
            "aa".into(),
            "Desk".into(),
            GameSubject {
                id: "halo".into(),
                title: "Halo".into(),
            },
            vec![
                PresetEntry::named("p1", "Work"),
                PresetEntry::named("p2", "Game"),
            ],
        ));
        assert_eq!(ScreenView::title(&s), "Preset for Halo");

        // Row 2 is p2, which this title already uses: a boundary, not a second write.
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty());
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));

        // Row 1 is p1 — the host's default, but not this title's, so it binds.
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Up), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::BindPreset {
                key: "aa".into(),
                game: Some("halo".into()),
                preset_id: Some("p1".into()),
            }]
        );

        // Row 0 clears the title's binding; it does not touch the host's.
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Up), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::BindPreset {
                key: "aa".into(),
                game: Some("halo".into()),
                preset_id: None,
            }]
        );
    }

    fn catalog(count: usize) -> Vec<PresetEntry> {
        (1..=count)
            .map(|i| PresetEntry::named(&format!("p{i}"), &format!("Preset {i}")))
            .collect()
    }

    /// Every frame of a script of inputs, as this screen draws it and as [`MenuList`] draws the
    /// same rows. At rest they are the same bytes, and at a whole scale so is every frame. At
    /// 1.35 a moving frame may be a rounding error apart: both step the same springs at the same
    /// instant, but a [`MenuList`] pads its viewport while it stands at an end and lays its rows
    /// out from there. The first frame differs too, as a [`MenuList`] cuts its foot by the reach
    /// of the frame before.
    #[test]
    fn the_rows_look_and_move_as_a_menu_list_has_them() {
        use crate::theme::Frame;
        use crate::widgets::{ListMsg, MenuList, FOOT_DETAIL_H};
        use MenuDir::{Down, Left, Up};

        let fonts = crate::theme::test_fonts(&[]);
        let (w, h) = (900, 600);
        let rect = Rect::from_wh(w as f32, h as f32);
        for (k, count, reduce) in [(1.0, 3, false), (1.35, 14, false), (1.0, 14, true)] {
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let hosts = [host(Some("p2"))];
            let ink = Frame::default().ink;
            let mut uis = [(); 2].map(|()| Frame::new(ink, reduce, false, 0.0));
            let mut s = Hosted::of(BindPreset::new("aa".into(), "Desk".into(), catalog(count)));
            let mut list = MenuList::new();
            let rows = rows(&s, Some("p2"));
            let mut inputs: Vec<Option<MenuEvent>> = Vec::new();
            for dir in [Down, Down, Down, Down, Down, Left, Up, Up, Up, Up, Up, Up] {
                inputs.extend([None; 5]);
                inputs.push(Some(MenuEvent::Move(dir)));
            }
            inputs.extend([Some(MenuEvent::Confirm)]);
            inputs.extend([None; 80]);
            inputs.extend([Some(MenuEvent::Move(Down)); 6]);
            inputs.extend([None; 80]);
            let mut rested = 0;
            for (n, ev) in inputs.into_iter().enumerate() {
                let mut shots = [Vec::new(), Vec::new()];
                let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
                for (which, shot) in shots.iter_mut().enumerate() {
                    let ui = &uis[which];
                    let mut ctx = Ctx {
                        hosts: &hosts,
                        ui,
                        ..Ctx::test(&mut settings, &library)
                    };
                    let canvas = surface.canvas();
                    canvas.clear(skia_safe::Color::from_rgb(20, 30, 50));
                    let dt = 1.0 / 60.0;
                    let pulse = if which == 0 {
                        let pulse = ev.and_then(|ev| s.menu(ev, &mut ctx, &mut Outbox::default()));
                        s.render(canvas, rect, k, dt, &fonts, &mut ctx);
                        pulse
                    } else {
                        let (msg, pulse) =
                            ev.map_or((ListMsg::None, None), |ev| list.menu(ev, rows.len()));
                        let foot = (FOOT_DETAIL_H * k) as f32;
                        let above = Rect::from_ltrb(0.0, 0.0, rect.right, rect.bottom - foot);
                        list.render(canvas, ui, above, &rows, &fonts, k, dt, true);
                        match msg {
                            ListMsg::Adjust(_) => Some(MenuPulse::Boundary),
                            _ => pulse,
                        }
                    };
                    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
                    shot.resize((w * h * 4) as usize, 0);
                    assert!(surface.read_pixels(&info, shot, (w * 4) as usize, (0, 0)));
                    shot.push(pulse.map_or(0, |p| p as u8 + 1));
                }
                let [new, old] = &shots;
                assert_eq!(new.last(), old.last(), "the pulse of input {n} at {k}");
                if new != old {
                    let off = new.iter().zip(old).map(|(a, b)| a.abs_diff(*b)).max();
                    let off = off.unwrap_or(0);
                    assert!(k != 1.0 && list.animating(), "frame {n} at {k}: {off} off");
                    assert!(off <= 5, "frame {n} at {k}: {off} off");
                }
                assert_eq!(s.tree().animating(), list.animating(), "frame {n} at {k}");
                rested += usize::from(!list.animating());
                uis = uis.map(|ui| ui.next(ink, reduce, false, 0.0));
            }
            assert!(rested > 10, "the script comes to rest at {k}");
            assert_eq!(
                s.announcement(&Ctx::test(&mut settings, &library))
                    .as_deref(),
                list.spoken()
            );
        }
    }

    /// The host's binding moves from one preset to another: the two rows change, the rest are
    /// left alone. Prints what each kind of frame costs.
    #[test]
    fn a_new_binding_edits_the_rows_it_changed() {
        let fonts = crate::theme::test_fonts(&[]);
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut s = Hosted::of(BindPreset::new("aa".into(), "Desk".into(), catalog(8)));
        let mut frame = |bound: &str| {
            let hosts = [host(Some(bound))];
            let mut ctx = Ctx {
                hosts: &hosts,
                ..Ctx::test(&mut settings, &library)
            };
            let rect = Rect::from_wh(900.0, 600.0);
            let t = std::time::Instant::now();
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            let drawn = t.elapsed();
            let t = std::time::Instant::now();
            s.catch_up(&mut ctx, &mut Outbox::default());
            (s.tree().last(), drawn, t.elapsed())
        };
        let (first, took, _) = frame("p1");
        println!("first frame: {first:?}, {took:?}");
        let (mut same, mut idle) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            let (work, took, show) = frame("p1");
            assert_eq!(work, Work::default());
            same.push(took);
            idle.push(show);
        }
        same.sort();
        idle.sort();
        println!(
            "nothing changed: {:?}, {:?} of it before the tree",
            same[30], idle[30]
        );
        let (work, took, _) = frame("p2");
        println!("a new binding: {work:?}, {took:?}");
        assert_eq!(work.edits, 4, "the painter and the label of two rows");
    }
}
