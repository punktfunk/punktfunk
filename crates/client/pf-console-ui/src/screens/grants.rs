//! "Not showing?": what makes a controller show up that the device does not see yet, one row
//! each, as [`crate::screens::Device::pad_rows`] lists them. Reached from the Controllers tab's
//! last card.
//!
//! A grant row asks the host through [`ConsoleCmd::PadAction`]. The Steam Controller switch is
//! the settings row of the same stored value, edited in place. With it on and Bluetooth access
//! refused, its line says so, and a handheld gains a row into the Settings app.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::screens::players::{PadAction, PadRow, Text, PASSTHROUGH};
use crate::screens::settings::rows::{self, RowId};
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::Fonts;
use crate::widgets::{ListMsg, MenuList, RowSpec};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};
use std::borrow::Cow;

pub(crate) struct GrantsScreen {
    list: MenuList,
    /// Set by the shell each frame: the host reports Bluetooth access refused.
    pub(crate) bluetooth_off: bool,
}

impl GrantsScreen {
    pub(crate) fn new() -> GrantsScreen {
        GrantsScreen {
            list: MenuList::new(),
            bluetooth_off: false,
        }
    }

    /// The switch is on and Bluetooth access is refused, so it reveals nothing.
    fn refused(&self, ctx: &Ctx) -> bool {
        self.bluetooth_off && rows::sc2_on(ctx.settings)
    }

    /// The device's rows; the Settings app's only where [`PadRow::AppSettings`] says.
    fn rows(&self, ctx: &Ctx) -> Vec<PadRow> {
        let into_settings = self.refused(ctx) && ctx.device.screen.is_some();
        (ctx.device.pad_rows().iter().copied())
            .filter(|r| *r != PadRow::AppSettings || into_settings)
            .collect()
    }

    fn focused(&self, ctx: &Ctx) -> Option<PadRow> {
        self.rows(ctx).get(self.list.cursor).copied()
    }

    /// Shared by pad and pointer. A grant runs or it does not; the switch steps.
    fn run(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let row = self.focused(ctx)?;
        let ask = |action: PadAction, fx: &mut Outbox| {
            // Empty key: the device is not an input device yet (SC2 keyboard/mouse mode).
            fx.cmds.push(ConsoleCmd::PadAction {
                action: action.id().to_string(),
                pad_key: String::new(),
                pad: String::new(),
                to: None,
            });
            Some(MenuPulse::Confirm)
        };
        match (row, msg) {
            (_, ListMsg::None) => pulse,
            (PadRow::Sc2Switch, msg) => {
                let (delta, wrap) = match msg {
                    ListMsg::Adjust(delta) => (delta, false),
                    _ => (1, true),
                };
                Some(
                    match ctx.write(|c| rows::adjust(RowId::Sc2Passthrough, delta, wrap, c)) {
                        true => rows::step_cue(RowId::Sc2Passthrough, ctx),
                        false => MenuPulse::Boundary,
                    },
                )
            }
            (_, ListMsg::Adjust(_)) => Some(MenuPulse::Boundary),
            (PadRow::Grant(action), ListMsg::Activate) => ask(action, fx),
            (PadRow::AppSettings, ListMsg::Activate) => ask(PadAction::AppSettings, fx),
        }
    }

    fn spec(&self, row: PadRow, ctx: &Ctx) -> RowSpec {
        match row {
            PadRow::Grant(action) => {
                let (label, verb) = grant_text(action);
                RowSpec {
                    label: label().into(),
                    value: Some(verb().into()),
                    ..RowSpec::default()
                }
            }
            PadRow::Sc2Switch => rows::row_spec(RowId::Sc2Passthrough, ctx, &[]),
            PadRow::AppSettings => {
                RowSpec::action(pf_l10n::client::pad_bluetooth_open_settings(), true)
            }
        }
    }
}

/// A grant row's label and verb.
fn grant_text(action: PadAction) -> (Text, Text) {
    (PASSTHROUGH.iter())
        .find(|(a, ..)| *a == action)
        .map_or((|| "", || ""), |(_, label, verb)| (*label, *verb))
}

impl ScreenView for GrantsScreen {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let (msg, pulse) = self.list.menu(ev, self.rows(ctx).len());
        self.run(msg, pulse, ctx, fx)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Some((msg, pulse)) = self.list.taken(p, self.rows(ctx).len()) else {
            return false;
        };
        fx.cue = self.run(msg, pulse, ctx, fx);
        true
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let row = self.spec(self.focused(ctx)?, ctx);
        Some(match row.value {
            Some(value) => format!("{}, {}", row.label, value),
            None => row.label,
        })
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        let first = match self.focused(ctx) {
            Some(PadRow::Grant(action)) => Hint::new(HintKey::Confirm, (grant_text(action).1)()),
            Some(PadRow::Sc2Switch) => Hint::new(HintKey::Adjust, pf_l10n::common::common_adjust()),
            Some(PadRow::AppSettings) => {
                Hint::new(HintKey::Confirm, pf_l10n::common::common_open())
            }
            None => return vec![done],
        };
        vec![first, done]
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
        let all = self.rows(ctx);
        // The Settings app's row goes when access comes back: keep the cursor on a row.
        self.list.cursor = self.list.cursor.min(all.len().saturating_sub(1));
        let specs: Vec<RowSpec> = all.iter().map(|r| self.spec(*r, ctx)).collect();
        self.list
            .render(canvas, ui, rect, &specs, fonts, k, dt, true);
    }

    /// Why the focused row exists; the switch's line says when access is refused.
    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>> {
        Some(match self.focused(ctx)? {
            PadRow::Grant(action) => detail(action).into(),
            PadRow::Sc2Switch | PadRow::AppSettings if self.refused(ctx) => {
                pf_l10n::client::pad_bluetooth_access_off().into()
            }
            PadRow::Sc2Switch | PadRow::AppSettings => rows::detail(RowId::Sc2Passthrough, ctx),
        })
    }

    fn title(&self) -> String {
        pf_l10n::console::console_pad_access_title().into()
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

fn detail(action: PadAction) -> &'static str {
    use pf_l10n::console as c;
    match action {
        PadAction::Sc2Bluetooth => pf_l10n::client::pad_sc2_bluetooth_detail(),
        PadAction::Sc2Usb => c::console_pad_sc2_usb_detail(),
        PadAction::DsUsb => c::console_pad_ds_usb_detail(),
        PadAction::DsHaptics => c::console_pad_ds_haptics_detail(),
        // Not rows here: pads carry rumble and their own menu the player actions; the Settings
        // app's row has its own line.
        PadAction::Rumble
        | PadAction::AppSettings
        | PadAction::Step
        | PadAction::Identify
        | PadAction::Forget
        | PadAction::TurnOff
        | PadAction::OrderStart
        | PadAction::OrderDone
        | PadAction::OrderBack
        | PadAction::Scan
        | PadAction::ScanStop
        | PadAction::Pair
        | PadAction::PowerOn
        | PadAction::BluetoothSettings => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::trust::Settings;

    #[test]
    fn ok_on_a_row_asks_the_host_for_that_grant() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = GrantsScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PadAction {
                action: "sc2_usb".into(),
                pad_key: String::new(),
                pad: String::new(),
                to: None,
            }]
        );
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some("Steam Controller 2 over USB, Grant")
        );
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
    }

    /// An iPad, as its console hands it: Apple, with a handheld screen.
    fn ipad() -> crate::screens::Device {
        crate::screens::Device {
            platform: crate::platform::Platform::Apple,
            screen: Some(crate::shell::DeviceScreen {
                full: (2732, 2048),
                safe: (2732, 2048),
            }),
            ..crate::screens::Device::test()
        }
    }

    /// Both forms lay out at 1280 × 800: Android's four grants, Apple's one switch. OK on the
    /// switch writes the stored value; with access refused its line says so and a row into the
    /// Settings app joins it.
    #[test]
    fn the_screen_holds_the_devices_rows() {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let library = crate::library::LibraryShared::default();
        let android = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            ..crate::screens::Device::test()
        };
        let mut settings = Settings::default();
        let mut ctx = Ctx {
            device: &android,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = GrantsScreen::new();
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        assert_eq!(s.rows(&ctx).len(), 4);
        assert!(s.rows(&ctx).iter().all(|r| matches!(r, PadRow::Grant(_))));

        let tablet = ipad();
        let mut settings = Settings::default();
        rows::set_extra_bool(&mut settings, rows::device_keys::SC2, false);
        let store = crate::store::SnapshotStore::new(settings.clone(), Vec::new());
        let mut ctx = Ctx {
            device: &tablet,
            store: &store,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = GrantsScreen::new();
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        assert_eq!(s.rows(&ctx), vec![PadRow::Sc2Switch]);
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some("Steam Controller 2 passthrough, Off")
        );
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty(), "a switch asks the host nothing");
        use crate::store::SettingsStore;
        assert!(rows::sc2_on(&store.load()), "OK turns it on, saved");
        assert_eq!(
            s.foot(&ctx).as_deref(),
            Some(pf_l10n::client::player_sc2_capture_hint())
        );

        s.bluetooth_off = true;
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        assert_eq!(s.rows(&ctx), vec![PadRow::Sc2Switch, PadRow::AppSettings]);
        assert_eq!(
            s.foot(&ctx).as_deref(),
            Some(pf_l10n::client::pad_bluetooth_access_off())
        );
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PadAction {
                action: "app_settings".into(),
                pad_key: String::new(),
                pad: String::new(),
                to: None,
            }]
        );

        // An Apple TV says the same and has no Settings app to open.
        let tv = crate::screens::Device {
            screen: None,
            tv: true,
            ..ipad()
        };
        let ctx = Ctx { device: &tv, ..ctx };
        assert_eq!(s.rows(&ctx), vec![PadRow::Sc2Switch]);
    }
}
