//! Bind the preset a plain A-press on a saved host connects with
//! (`KnownHost::preset_id`). Reached from the host tile's Options menu.
//!
//! Choosing emits [`ConsoleCmd::BindPreset`]; the checkmark is read back from
//! the host row, never stored here. Pinning is the sibling (`pin_hosts.rs`):
//! a pin adds a card, this changes what the primary tile itself does.
//!
//! [`BindPreset`] is the screen's state, and [`BindPreset::step`] the one place it acts.
//! [`View`] is what it looks like. [`BindPresetScreen`] is both to the shell.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::render::Painted;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::store::PresetEntry;
use crate::theme::{corner, space, Fonts};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::{RowSpec, FOOT_DETAIL_H, ROW_MAX_W};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// The title this screen binds for. Absent = the host's own default.
#[derive(Clone, PartialEq)]
pub(crate) struct GameSubject {
    pub id: String,
    pub title: String,
}

#[derive(Clone, PartialEq)]
struct BindPreset {
    /// Host primary key (fingerprint or `addr:port`), never a pinned-card composite.
    host_key: String,
    host_name: String,
    /// Catalog snapshot at construction; it is not refreshed while the screen is open.
    presets: Vec<PresetEntry>,
    /// Set when the menu was raised on a title rather than the host tile. Same catalog
    /// and same radio behaviour either way — only the binding it writes differs.
    game: Option<GameSubject>,
}

enum Msg {
    /// OK on a row: 0 is no preset, the rest are the catalog's.
    Choose(usize),
}

impl BindPreset {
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

    /// Read from the model, never remembered: the row's chip and its `game_presets`
    /// ARE the state, so the checkmark cannot disagree with what the carousel shows.
    fn bound(&self, ctx: &Ctx) -> Option<String> {
        let row = ctx.hosts.iter().find(|r| r.key == self.host_key)?;
        match &self.game {
            Some(g) => row.game_presets.get(&g.id).cloned(),
            None => row.bound_preset.as_ref().map(|p| p.id.clone()),
        }
    }

    /// Row 0 is what "no binding" MEANS here: globals for a host, the host's own default for a
    /// title. Naming the fallback beats "None".
    fn rows(&self, bound: Option<&str>) -> Vec<RowSpec> {
        let (none, marker) = match self.game {
            Some(_) => (
                pf_l10n::console::console_preset_bind_host_default(),
                pf_l10n::console::console_preset_bind_in_use(),
            ),
            None => (
                pf_l10n::console::console_preset_bind_none(),
                pf_l10n::console::console_preset_bind_default(),
            ),
        };
        let presets = self.presets.iter().map(|p| (Some(&*p.id), &*p.name));
        std::iter::once((None, none))
            .chain(presets)
            .map(|(id, label)| {
                let current = bound == id;
                RowSpec {
                    id: id.map(str::to_owned),
                    label: label.to_owned(),
                    value: Some(if current { marker } else { "" }.to_owned()),
                    value_dim: !current,
                    ..RowSpec::default()
                }
            })
            .collect()
    }
}

/// The choices in the form column, over the line of the foot. `bound` is the preset bound now.
#[component]
fn View(state: Rc<BindPreset>, bound: Option<String>) -> Element {
    rsx! {
        scroll { grow: true, center: true, edge: true,
            column {
                fill: true,
                max_width: ROW_MAX_W,
                gap: space::ROW_GAP,
                recoil: Recoil::Each(Axis::Vertical),
                for (i, row) in state.rows(bound.as_deref()).into_iter().enumerate() {
                    paint {
                        key: "{i}",
                        focusable: corner::BLOCK,
                        label: row.spoken(),
                        painter: Painted::new(row),
                        enter: Enter::Row(i),
                        onactivate: move |_| send(Msg::Choose(i)),
                    }
                }
            }
        }
        column { height: FOOT_DETAIL_H }
    }
}

pub(crate) struct BindPresetScreen {
    state: Rc<BindPreset>,
    list: Host<ViewProps>,
}

impl BindPresetScreen {
    /// Its list moves by itself ([`Host::restless`]).
    pub(crate) fn moves(&self) -> bool {
        self.list.restless()
    }

    pub(crate) fn new(
        host_key: String,
        host_name: String,
        presets: Vec<PresetEntry>,
    ) -> BindPresetScreen {
        BindPresetScreen::of(BindPreset {
            host_key,
            host_name,
            presets,
            game: None,
        })
    }

    /// The same screen bound to one title instead of the host tile.
    pub(crate) fn for_game(
        host_key: String,
        host_name: String,
        game: GameSubject,
        presets: Vec<PresetEntry>,
    ) -> BindPresetScreen {
        BindPresetScreen::of(BindPreset {
            host_key,
            host_name,
            presets,
            game: Some(game),
        })
    }

    fn of(state: BindPreset) -> BindPresetScreen {
        BindPresetScreen {
            state: Rc::new(state),
            list: Host::new(View),
        }
    }

    pub(crate) fn host_name(&self) -> &str {
        &self.state.host_name
    }

    /// A preset that is gone launches as no binding does, so the first row is marked. OK there
    /// still clears it.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let has = |id: &String| self.state.presets.iter().any(|p| p.id == *id);
        ViewProps {
            state: self.state.clone(),
            bound: self.state.bound(ctx).filter(has),
        }
    }
}

impl ScreenView for BindPresetScreen {
    /// Stack title: the subject the user picked is the one named.
    fn title(&self) -> String {
        match &self.state.game {
            Some(g) => pf_l10n::console::console_preset_bind_title_game(&g.title),
            None => pf_l10n::console::console_preset_bind_title_host(self.host_name()),
        }
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (props, state) = (self.props(ctx), &mut self.state);
        let step = |msg, fx: &mut Outbox| Rc::make_mut(state).step(msg, ctx, fx);
        self.list.menu(props, ev, fx, step)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let (props, state) = (self.props(ctx), &mut self.state);
        let step = |msg, fx: &mut Outbox| Rc::make_mut(state).step(msg, ctx, fx);
        self.list.pointer(props, p, fx, step)
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        let verb = if self.state.game.is_some() {
            pf_l10n::console::console_hint_use_for_title()
        } else {
            pf_l10n::console::console_hint_set_default()
        };
        vec![Hint::new(HintKey::Confirm, verb), done]
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let props = self.props(ctx);
        // No row says that focus reached it.
        let step = |s: &mut Self, _: Msg| s.props(ctx);
        let ui = ctx.ui;
        Host::frame(
            self,
            |s| &mut s.list,
            props,
            canvas,
            ui,
            fonts,
            rect,
            k,
            dt,
            step,
        );
    }

    fn press(&mut self) {
        self.list.tree().press();
    }

    fn pan(&mut self, p: Pointer) -> bool {
        self.list.tree().pan(p, &mut |_, _| false)
    }

    fn announcement(&self, _ctx: &Ctx) -> Option<String> {
        self.list.spoken().map(str::to_owned)
    }

    /// The explainer under the list; with no presets, where to make one.
    fn foot(&self, _ctx: &Ctx) -> Option<std::borrow::Cow<'static, str>> {
        Some(if self.state.presets.is_empty() {
            pf_l10n::console::console_preset_bind_empty().into()
        } else if self.state.game.is_some() {
            pf_l10n::console::console_preset_bind_game_hint().into()
        } else {
            pf_l10n::client::preset_bind_host_hint().into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HostRow, PresetChip};
    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::trust::Settings;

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

    fn screen() -> BindPresetScreen {
        BindPresetScreen::new(
            "aa".into(),
            "Desk".into(),
            vec![
                PresetEntry::named("p1", "Work"),
                PresetEntry::named("p2", "Game"),
            ],
        )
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
        let mut s = BindPresetScreen::new("aa".into(), "Desk".into(), Vec::new());
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 800.0, 600.0);
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        assert!(s.list.row_rect(0).is_some(), "the row is drawn");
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
        let mut s = BindPresetScreen::for_game("aa".into(), "Desk".into(), game, presets);
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 800.0, 600.0);
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        let marked = format!(
            "{}, {}",
            pf_l10n::console::console_preset_bind_host_default(),
            pf_l10n::console::console_preset_bind_in_use()
        );
        assert_eq!(s.list.spoken(), Some(marked.as_str()));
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
        let mut s = BindPresetScreen::for_game(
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
        );
        assert_eq!(s.title(), "Preset for Halo");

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
        use crate::widgets::{ListMsg, MenuList};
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
            let mut s = BindPresetScreen::new("aa".into(), "Desk".into(), catalog(count));
            let mut list = MenuList::new();
            let rows = s.state.rows(Some("p2"));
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
                assert_eq!(s.list.animating(), list.animating(), "frame {n} at {k}");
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
        let mut s = BindPresetScreen::new("aa".into(), "Desk".into(), catalog(8));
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
            let props = s.props(&ctx);
            let t = std::time::Instant::now();
            s.list.show(props);
            (s.list.tree().last(), drawn, t.elapsed())
        };
        let (first, took, _) = frame("p1");
        println!("first frame: {first:?}, {took:?}");
        let (mut same, mut idle) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            let (work, took, show) = frame("p1");
            assert_eq!(work, crate::render::Work::default());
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
