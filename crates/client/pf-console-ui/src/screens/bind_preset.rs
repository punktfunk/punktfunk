//! Bind the preset a plain A-press on a saved host connects with
//! (`KnownHost::preset_id`). Reached from the host tile's Options menu.
//!
//! Choosing emits [`ConsoleCmd::BindPreset`]; the checkmark is read back from
//! the host row, never stored here. Pinning is the sibling (`pin_hosts.rs`):
//! a pin adds a card, this changes what the primary tile itself does.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::store::PresetEntry;
use crate::theme::Fonts;
use crate::widgets::{ListMsg, MenuList, RowSpec, FOOT_DETAIL_H};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};

/// The title this screen binds for. Absent = the host's own default.
pub(crate) struct GameSubject {
    pub id: String,
    pub title: String,
}

pub(crate) struct BindPresetScreen {
    /// Host primary key (fingerprint or `addr:port`), never a pinned-card composite.
    host_key: String,
    host_name: String,
    /// Catalog snapshot at construction; it is not refreshed while the screen is open.
    presets: Vec<PresetEntry>,
    /// Set when the menu was raised on a title rather than the host tile. Same catalog
    /// and same radio behaviour either way — only the binding it writes differs.
    game: Option<GameSubject>,
    list: MenuList,
}

impl BindPresetScreen {
    pub(crate) fn new(
        host_key: String,
        host_name: String,
        presets: Vec<PresetEntry>,
    ) -> BindPresetScreen {
        BindPresetScreen {
            host_key,
            host_name,
            presets,
            game: None,
            list: MenuList::new(),
        }
    }

    /// The same screen bound to one title instead of the host tile.
    pub(crate) fn for_game(
        host_key: String,
        host_name: String,
        game: GameSubject,
        presets: Vec<PresetEntry>,
    ) -> BindPresetScreen {
        BindPresetScreen {
            game: Some(game),
            ..BindPresetScreen::new(host_key, host_name, presets)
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

    fn choice(&self, i: usize) -> Option<Option<&str>> {
        if i == 0 {
            Some(None)
        } else {
            self.presets.get(i - 1).map(|p| Some(p.id.as_str()))
        }
    }

    fn len(&self) -> usize {
        self.presets.len() + 1
    }

    /// Radio, not toggle: re-selecting the bound row is a boundary; ◀/▶ do nothing.
    fn choose(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let Some(choice) = self.choice(self.list.cursor) else {
            return pulse;
        };
        match msg {
            ListMsg::Adjust(_) => Some(MenuPulse::Boundary),
            ListMsg::None => pulse,
            ListMsg::Activate => {
                let current = self.bound(ctx);
                if current.as_deref() == choice {
                    return Some(MenuPulse::Boundary);
                }
                fx.cmds.push(ConsoleCmd::BindPreset {
                    key: self.host_key.clone(),
                    game: self.game.as_ref().map(|g| g.id.clone()),
                    preset_id: choice.map(str::to_owned),
                });
                Some(MenuPulse::Confirm)
            }
        }
    }
}

impl ScreenView for BindPresetScreen {
    /// Stack title: the subject the user picked is the one named.
    fn title(&self) -> String {
        match &self.game {
            Some(g) => pf_l10n::console::console_preset_bind_title_game(&g.title),
            None => pf_l10n::console::console_preset_bind_title_host(self.host_name()),
        }
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let (msg, pulse) = self.list.menu(ev, self.len());
        self.choose(msg, pulse, ctx, fx)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Some((msg, pulse)) = self.list.taken(p, self.len()) else {
            return false;
        };
        fx.cue = self.choose(msg, pulse, ctx, fx);
        true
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

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        let list_rect = Rect::from_ltrb(
            rect.left,
            rect.top,
            rect.right,
            rect.bottom - (FOOT_DETAIL_H * k) as f32,
        );
        // A preset that is gone launches as no binding does, so the first row is marked. OK there
        // still clears it.
        let bound = (self.bound(ctx)).filter(|id| self.presets.iter().any(|p| p.id == *id));
        let rows: Vec<RowSpec> = (0..self.len())
            .map(|i| {
                let (label, id) = if i == 0 {
                    // Row 0 is what "no binding" MEANS here: globals for a host, the
                    // host's own default for a title. Naming the fallback beats "None".
                    let none = if self.game.is_some() {
                        pf_l10n::console::console_preset_bind_host_default()
                    } else {
                        pf_l10n::console::console_preset_bind_none()
                    };
                    (none.to_string(), None)
                } else {
                    let PresetEntry { id, name, .. } = &self.presets[i - 1];
                    (name.clone(), Some(id.as_str()))
                };
                let current = bound.as_deref() == id;
                let marker = if self.game.is_some() {
                    pf_l10n::console::console_preset_bind_in_use()
                } else {
                    pf_l10n::console::console_preset_bind_default()
                };
                RowSpec {
                    header: None,
                    label,
                    value: Some(if current {
                        marker.into()
                    } else {
                        String::new()
                    }),
                    value_dim: !current,
                    caret: false,
                    adjustable: false,
                    enabled: true,
                    ..RowSpec::default()
                }
            })
            .collect();
        self.list
            .render(canvas, ui, list_rect, &rows, fonts, k, dt, true);
    }

    /// The explainer under the list; with no presets, where to make one.
    fn foot(&self, _ctx: &Ctx) -> Option<std::borrow::Cow<'static, str>> {
        Some(if self.presets.is_empty() {
            pf_l10n::console::console_preset_bind_empty().into()
        } else if self.game.is_some() {
            pf_l10n::console::console_preset_bind_game_hint().into()
        } else {
            pf_l10n::client::preset_bind_host_hint().into()
        })
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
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
        let mut s = BindPresetScreen {
            game: Some(game),
            ..screen()
        };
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
}
