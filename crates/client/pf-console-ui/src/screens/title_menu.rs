//! What a person can do with a title. Y on a cover opens it as a sheet beside that cover, and Y on
//! the title's page over the page. The page has some of it as buttons too, and does and says it
//! through here.
//!
//! [`TitleMenu`] is the title with what can be done with it, and [`Open`] the sheet as the screen
//! under it holds it: the screen hands it its messages and its hints, and draws [`View`] last. Every
//! action but the presets closes it. [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::library::LibraryGame;
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::library::{Customize, LibraryScreen};
use crate::screens::profiles::ProfileBook;
use crate::screens::title::{Pictures, TitlePage};
use crate::screens::{Ctx, Device, Outbox, Screen};
use crate::store::SettingsStore;
use crate::view::Hosted;
use pf_client_core::console::OverlayAction;
use pf_client_core::library::InstallAction;
use pf_client_core::menu_nav::MenuPulse;
use std::rc::Rc;

mod view;
pub(crate) use view::{View, ViewProps};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    CopyLink,
    /// A home-screen shortcut that opens the title. Android off TV only.
    HomeScreen,
    /// The title's link as a launcher file a frontend opens. Android off TV only.
    LauncherFile,
    /// The presets, for one launch of this title.
    PlayWith,
    /// Launch the title, or bring back the one the host has up.
    Play,
    /// End the title on the host: only one this device launched and the host still runs.
    EndGame,
    /// Start, resume, pause or remove the title's download: the one its files allow.
    Files(InstallAction),
    /// Mark or unmark the title on this device.
    Favorite,
    /// Take the title off the shelf of the profile this device plays as, where the box lets
    /// it (`pf_client_core::hide::offer`).
    Hide,
    /// The title's page.
    TitleDetails,
    /// Which rows Home shows, and in what order. In a menu that is open from Home.
    HomeRows,
    /// [`Screen::BindPreset`] for the title.
    BindPreset,
    /// Connect once with preset `i`; `None` is the host's own binding.
    Preset(Option<usize>),
}

impl Action {
    /// What the row is called in the tree: it keeps its focus while others come and go, as when a
    /// download starts.
    fn id(self) -> String {
        format!("menu {self:?}")
    }

    /// The row only means something for a stream: this device's own host offers none.
    fn stream_only(self) -> bool {
        matches!(
            self,
            Action::PlayWith | Action::Preset(_) | Action::BindPreset
        )
    }

    /// The row loses what the player cannot get back, unsaved progress or a download: the first
    /// press arms it, the second fires.
    fn destructive(self) -> bool {
        matches!(self, Action::EndGame | Action::Files(InstallAction::Remove))
    }
}

/// A title, and what can be done with it.
#[derive(Clone)]
pub(crate) struct TitleMenu {
    /// The serving host (pin included), so a link off a pinned card still streams as that card
    /// does.
    pub(super) host: HostRow,
    /// By value: the list under this menu can change while it is up.
    pub(super) game: Rc<LibraryGame>,
    /// What the title's page shows at once. `None` on that page, where nothing leads to it.
    page: Option<Pictures>,
    /// The rows are the presets, for one launch.
    presets: bool,
    /// A destructive row armed on the first press fires on the second. `Option<Action>`:
    /// arming End game must not fire Remove if focus moved.
    armed: Option<Action>,
    /// It is open from Home, so it leads to Home's rows too.
    from_home: bool,
}

/// What a person does in the sheet. A row is called by its place among the rows.
pub(crate) enum Msg {
    On(usize),
    Choose(usize),
    /// Back, or a press beside the sheet.
    Close,
}

impl TitleMenu {
    pub(crate) fn new(host: &HostRow, game: &LibraryGame, page: Option<Pictures>) -> TitleMenu {
        TitleMenu {
            host: host.clone(),
            game: Rc::new(game.clone()),
            page,
            presets: false,
            armed: None,
            from_home: false,
        }
    }

    /// This menu, open from Home.
    pub(crate) fn on_home(self) -> TitleMenu {
        TitleMenu {
            from_home: true,
            ..self
        }
    }

    /// Takes what the console's lists say now of the title and its host. `list` is the host's list
    /// that was read last. What is in neither list stays as it was.
    pub(super) fn follow(&mut self, list: &mut Option<u64>, ctx: &Ctx) {
        let row = ctx.hosts.iter().find(|h| h.key == self.host.key);
        if let Some(row) = row.filter(|row| **row != self.host) {
            self.host = row.clone();
        }
        let own = ctx.library.req().host == self.host.fp_hex;
        let now = own.then(|| ctx.library.generation());
        if now.is_none() || now == std::mem::replace(list, now) {
            return;
        }
        let shelf = ctx.library.snapshot();
        if let Some(game) = shelf.games.iter().find(|g| g.id == self.game.id) {
            self.game = Rc::new(game.clone());
        }
    }

    /// Commands address the host, not a pinned card's composite key.
    fn host_key(&self) -> &str {
        self.host.host_key()
    }

    /// The rows this menu has now, on this device.
    pub(super) fn rows(&self, ctx: &Ctx) -> Vec<Action> {
        if self.presets {
            let each = (0..ctx.store.presets().len()).map(|i| Action::Preset(Some(i)));
            return std::iter::once(Action::Preset(None)).chain(each).collect();
        }
        let mut rows = vec![Action::PlayWith, Action::Favorite];
        rows.extend(self.hide_name(ctx.profiles).map(|_| Action::Hide));
        match self.page {
            Some(_) => rows.extend([Action::TitleDetails, Action::CopyLink]),
            None => rows.extend([Action::CopyLink, Action::HomeScreen, Action::LauncherFile]),
        }
        let files = self.game.install.as_ref().and_then(|f| f.action);
        rows.extend(files.map(Action::Files));
        rows.extend(self.game.endable.then_some(Action::EndGame));
        rows.extend(self.from_home.then_some(Action::HomeRows));
        rows.retain(|a| self.offers(*a, ctx.device));
        rows
    }

    /// Whether `action` is one for this title on this device. A TV has no clipboard, so no Copy link;
    /// home-screen shortcuts and launcher files are Android's, off TV. This device's own host offers
    /// no stream verb ([`Action::stream_only`]).
    pub(super) fn offers(&self, action: Action, device: &Device) -> bool {
        match action {
            _ if self.host.local && action.stream_only() => false,
            Action::Hide => device.hides,
            Action::CopyLink => !device.tv,
            Action::HomeScreen | Action::LauncherFile => {
                (device.platform.facts().launcher_files).given(device.tv)
            }
            _ => true,
        }
    }

    /// The name of the profile a title here hides for: the one its shelf plays as, where the
    /// box lets this device hide its titles. Never for the desktop tile, which is the host.
    fn hide_name(&self, book: &ProfileBook) -> Option<String> {
        let pick = self.host.remembered().map(|p| p.id.as_str());
        let row = pf_client_core::hide::offer(book.listed(&self.host.fp_hex), pick)?;
        (self.game.id != crate::library::DESKTOP_ID).then(|| row.display_name.clone())
    }

    /// The title is marked on this device.
    fn is_favorite(&self, settings: &pf_client_core::trust::Settings) -> bool {
        crate::library::favorites(settings, &self.host.fp_hex).contains(&self.game.id)
    }

    pub(super) fn label(&self, a: Action, ctx: &Ctx) -> String {
        let (host, game) = (&self.host, &self.game);
        match a {
            Action::CopyLink => pf_l10n::client::hostcard_copy_link().into(),
            Action::HomeScreen => pf_l10n::client::link_home_screen().into(),
            Action::LauncherFile => pf_l10n::client::link_launcher_file().into(),
            Action::PlayWith if LibraryScreen::on_desk(host, game) => {
                pf_l10n::console::console_card_connect_with().into()
            }
            Action::PlayWith if game.running => pf_l10n::client::lib_resume_with_preset().into(),
            Action::PlayWith => pf_l10n::client::lib_play_with_preset().into(),
            Action::Play if game.running => LibraryScreen::ok_word(host, game).into(),
            Action::Play => pf_l10n::common::common_play().into(),
            Action::EndGame if self.armed == Some(a) => {
                pf_l10n::client::lib_end_game_armed().into()
            }
            Action::EndGame => pf_l10n::client::lib_end_game().into(),
            Action::Files(InstallAction::Remove) if self.armed == Some(a) => {
                pf_l10n::client::lib_download_remove_armed().into()
            }
            Action::Files(f) => f.label(game.install.as_ref().map(|i| &i.install)),
            Action::Favorite if self.is_favorite(ctx.settings) => {
                pf_l10n::client::lib_favorite_remove().into()
            }
            Action::Favorite => pf_l10n::client::lib_favorite_add().into(),
            Action::Hide => {
                pf_l10n::client::lib_hide_for(self.hide_name(ctx.profiles).unwrap_or_default())
            }
            Action::TitleDetails => pf_l10n::client::lib_title_details().into(),
            Action::HomeRows => pf_l10n::console::console_home_rows().into(),
            Action::BindPreset => pf_l10n::client::lib_title_preset().into(),
            Action::Preset(None) => pf_l10n::client::hostcard_default_settings().into(),
            Action::Preset(Some(i)) => {
                let presets = ctx.store.presets();
                presets.get(i).map(|p| p.name.clone()).unwrap_or_default()
            }
        }
    }

    /// `punktfunk://` from the store at activation, never at open: the host may have left
    /// the store while the menu was up.
    fn link(&self, store: &dyn SettingsStore) -> Option<String> {
        crate::screens::saved_host_link(
            store,
            &self.host.fp_hex,
            &self.host.addr,
            self.host.port,
            self.host.pin.as_ref().map(|p| p.id.as_str()),
            Some(self.game.id.as_str()),
        )
    }

    /// What a shortcut or launcher file is called: the title, or the host for its desktop.
    fn link_title(&self) -> String {
        match self.game.id == crate::library::DESKTOP_ID {
            true => self.host.name.clone(),
            false => self.game.title.clone(),
        }
    }

    /// Does what `action` says, or arms it. `false`: the sheet stays.
    pub(super) fn run(&mut self, action: Action, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        // A destructive row's first press only arms it.
        if action.destructive() && self.armed != Some(action) {
            self.armed = Some(action);
            return false;
        }
        let store = ctx.store;
        let (host, game) = (&self.host, &self.game);
        match action {
            Action::PlayWith => {
                self.presets = true;
                return false;
            }
            Action::TitleDetails => {
                let pictures = self.page.clone().unwrap_or_default();
                fx.push(TitlePage::screen(host, game, pictures));
            }
            Action::HomeRows => fx.push(Screen::Customize(Hosted::of(Customize::default()))),
            // What OK on the cover does.
            Action::Play => fx.connect = Some(LibraryScreen::launch_on(host, game)),
            Action::Favorite => {
                let mut on = false;
                ctx.write(|c| {
                    on = crate::library::toggle_favorite(c.settings, &host.fp_hex, &game.id);
                    true
                });
                fx.toast = Some(if on {
                    pf_l10n::client::lib_favorite_added(&game.title)
                } else {
                    pf_l10n::client::lib_favorite_removed(&game.title)
                });
            }
            // The title leaves the shelf when the host says it took it; its answer is the toast.
            Action::Hide => {
                let (Some(name), Some(profile)) = (self.hide_name(ctx.profiles), host.remembered())
                else {
                    return true;
                };
                fx.cmds.push(ConsoleCmd::SetHidden {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    profile: profile.id.clone(),
                    name,
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    hidden: true,
                });
                if self.page.is_none() {
                    fx.pop();
                }
            }
            Action::CopyLink => match self.link(store) {
                Some(url) => {
                    fx.copy = Some(url);
                    fx.toast = Some(pf_l10n::client::hostcard_link_copied().into());
                }
                None => fx.toast = Some(pf_l10n::client::lib_host_not_saved().into()),
            },
            // No toast: the OS's own confirmation or save dialog follows.
            Action::HomeScreen | Action::LauncherFile => match self.link(store) {
                Some(url) => {
                    let title = self.link_title();
                    fx.action = Some(match action {
                        Action::HomeScreen => OverlayAction::PinShortcut { url, title },
                        _ => OverlayAction::SaveLauncherFile { url, title },
                    });
                }
                None => fx.toast = Some(pf_l10n::client::lib_host_not_saved().into()),
            },
            // It does what Play does: the preset is the stream's, not the title's.
            Action::Preset(i) => {
                let preset = i.and_then(|i| store.presets().get(i).map(|p| p.id.clone()));
                fx.connect = Some(LibraryScreen::launch_on(host, game).with_preset(preset));
            }
            Action::BindPreset => {
                let screen = super::bind_preset::BindPreset::for_game(
                    self.host_key().to_string(),
                    host.name.clone(),
                    super::bind_preset::GameSubject {
                        id: game.id.clone(),
                        title: game.title.clone(),
                    },
                    store.presets(),
                );
                fx.push(Screen::BindPreset(Hosted::of(screen)));
            }
            Action::EndGame => {
                fx.cmds.push(ConsoleCmd::EndGame {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    profile: None,
                });
                fx.toast = Some(pf_l10n::client::lib_end_game_ending(&game.title));
            }
            Action::Files(f) => {
                fx.cmds.push(ConsoleCmd::Install {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    action: f,
                });
                fx.toast = Some(match f {
                    InstallAction::Install | InstallAction::Resume => {
                        pf_l10n::client::lib_install_starting(&game.title)
                    }
                    InstallAction::Pause => pf_l10n::client::lib_download_pausing(&game.title),
                    InstallAction::Remove => pf_l10n::client::lib_removing(&game.title),
                });
            }
        }
        true
    }

    /// What stands over the presets. The actions stand beside their title and need no words.
    fn heading(&self) -> Option<String> {
        let (host, game) = (&self.host, &self.game);
        self.presets.then(|| match game.running {
            _ if LibraryScreen::on_desk(host, game) => {
                pf_l10n::console::console_card_connect_with_title(&host.name)
            }
            true => pf_l10n::client::lib_resume_with_title(&game.title),
            false => pf_l10n::client::lib_play_with_title(&game.title),
        })
    }
}

/// The top left corner of a sheet on its page, design units.
pub(crate) type Spot = (f64, f64);

/// The sheet over a screen, while it is up.
#[derive(Default)]
pub(crate) struct Open {
    menu: Option<Box<TitleMenu>>,
    /// Beside what has focus on the page.
    spot: Option<Spot>,
}

impl Open {
    pub(crate) fn raise(&mut self, menu: TitleMenu) {
        self.menu = Some(Box::new(menu));
    }

    pub(crate) fn is_up(&self) -> bool {
        self.menu.is_some()
    }

    /// Keeps where the last frame of the screen said that the sheet stands ([`Open::spot`]).
    pub(crate) fn stands(&mut self, spot: Option<Spot>) {
        self.spot = spot;
    }

    pub(crate) fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let menu = self.menu.as_mut()?;
        let rows = menu.rows(ctx);
        match msg {
            // Arming is per row: leaving it must not leave a live trigger on the next one.
            Msg::On(i) => {
                menu.armed = menu.armed.filter(|a| rows.get(i) == Some(a));
                Some(MenuPulse::Move)
            }
            Msg::Choose(i) => {
                if menu.run(*rows.get(i)?, ctx, fx) {
                    self.menu = None;
                }
                Some(MenuPulse::Confirm)
            }
            Msg::Close if menu.presets => {
                menu.presets = false;
                Some(MenuPulse::Back)
            }
            Msg::Close => {
                self.menu = None;
                Some(MenuPulse::Back)
            }
        }
    }

    /// The legend while the sheet is up, in place of its screen's.
    pub(crate) fn hints(&self) -> Option<Vec<Hint>> {
        self.is_up().then(|| {
            vec![
                Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
                Hint::new(HintKey::Back, pf_l10n::common::common_close()),
            ]
        })
    }
}

#[cfg(test)]
mod tests;
