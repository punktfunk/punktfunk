//! What the host knows about each compositor: its id, its label, the desktop integration it
//! offers, and how the host picks one to drive (the operator pin, the live session, the
//! desktop name).

use super::*;
use crate::screen::Order;
use punktfunk_core::CompositorPref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compositor {
    /// KWin / Plasma 6 — `zkde_screencast` virtual output.
    Kwin,
    /// Sway and scroll — headless `swaymsg create_output`. River is detected here too, for
    /// input only: it has no sway IPC.
    Wlroots,
    /// Mutter / GNOME — headless backend + Mutter DBus `RecordVirtual`.
    Mutter,
    /// gamescope — spawned headless at the client's size/refresh; capture its PipeWire node.
    Gamescope,
    /// Hyprland — `hyprctl output create` + xdph ScreenCast. Distinct from
    /// [`Wlroots`]: it serves the wlr client protocols without wlroots (0.42+), so
    /// virtual-input is shared but IPC and portal are not.
    Hyprland,
    /// niri — `CreateVirtualOutput` over its JSON IPC socket. Only a niri that serves that
    /// request can host (the biri fork today); `design/niri-support.md`.
    Niri,
    /// Umbriel, Noctalia's wlroots compositor — `output-create` over its JSON IPC socket,
    /// captured directly (no portal). `design/umbriel-support.md`.
    Umbriel,
    /// mango, a dwl-based wlroots compositor: a named headless output over its JSON IPC socket,
    /// moded over output management and captured directly (no portal).
    Mango,
    /// Aqueous, a River fork on wlroots: a named virtual output made and moded over its output
    /// socket and captured directly (no portal).
    Aqueous,
    /// The pf-vdisplay IddCx driver — a Windows host's only backend. Never in [`Compositor::all`].
    Windows,
    /// A macOS host: a session's own screen is a virtual display where macOS offers one, else
    /// a mirror of the main display (`vdisplay/macos.rs`). Never in [`Compositor::all`].
    #[cfg(target_os = "macos")]
    MacOs,
}

/// What the host knows about one compositor before it talks to it. [`Compositor::facts`] writes
/// one row per compositor, and a row that leaves out a field does not build.
struct Facts {
    /// The wire value. macOS has none.
    pref: CompositorPref,
    id: &'static str,
    /// The name its own virtual display goes by ([`DisplayKind::name`]).
    display_name: &'static str,
    label: &'static str,
    /// The host OS it runs on. [`Compositor::all`] lists the Linux rows.
    os: Os,
    session: Session,
    /// Process names a live session of it runs under, matched exactly.
    comm: &'static [&'static str],
    /// Names its desktop goes by in `XDG_CURRENT_DESKTOP`, in upper case. [`SNIFF_ORDER`] says
    /// which compositor's names are read first.
    xdg: &'static [&'static str],
    /// Portal units a switch to it restarts so they re-read the session's environment, in
    /// restart order.
    restarts_portal: &'static [&'static str],
    output: Output,
    pointer: Pointer,
    pen: bool,
    own_clipboard: bool,
    windows: WindowList,
    hdr: Hdr,
    settles_env: bool,
    keep_monitors: bool,
    rates: Rates,
    primary: bool,
    launch_workspace: bool,
    /// How a new screen of it gets its scale ([`crate::Screen`]).
    scale: Order,
    /// How the arrangement pass places a display it makes among the desktop's outputs.
    placing: Placing,
    /// A second session can join a live display of it (`mode_conflict: join`). Linux backends
    /// give the joiner a second capture ([`VirtualDisplay::join_cast`]); Windows and macOS share
    /// the display inside their own `create`.
    shares: bool,
    /// What a config reload does to the heads its `exclusive` sessions switched off.
    reload: Reload,
}

enum Os {
    Linux,
    Windows,
    #[cfg(target_os = "macos")]
    Mac,
}

/// How a session on a compositor comes to be, and the kind a live one shows as.
#[derive(Clone, Copy)]
pub enum Session {
    /// A desktop someone logged into. The host attaches to it.
    Desktop(ActiveKind),
    /// A compositor the host can start itself. A live one it did not start is the box's own.
    Nested(ActiveKind),
    /// The host OS's own desktop: Windows, macOS.
    System,
}

impl Session {
    /// The kind a live session shows as. The host OS's own desktop has none.
    pub(crate) fn kind(self) -> Option<ActiveKind> {
        match self {
            Session::Desktop(kind) | Session::Nested(kind) => Some(kind),
            Session::System => None,
        }
    }

    /// A compositor the host can start itself: a session on it brings its own input, launches
    /// and screen, and plays on no desk.
    pub fn is_nested(self) -> bool {
        matches!(self, Session::Nested(_))
    }

    /// The box's Game Mode: Steam owns its screen, and leaving it ends its apps.
    pub fn is_game_mode(self) -> bool {
        matches!(self, Session::Nested(ActiveKind::Gaming))
    }
}

/// The outputs a compositor gives a session.
#[derive(Clone, Copy)]
pub enum Output {
    /// A virtual display of its own for each screen a session asks for.
    Many,
    /// One output, the nested game's: it paints on the game's commit, a new mode respawns the
    /// game, and further screens wait until the session moves.
    Game,
}

impl Output {
    /// The display is the game's one output.
    pub fn is_the_game(self) -> bool {
        matches!(self, Output::Game)
    }
}

/// Where a compositor's HDR answer comes from, before a display exists.
#[derive(Clone, Copy)]
pub enum Hdr {
    /// Our own build: 10-bit BT.2020 PQ, 10-bit SDR, and an HDR state that names what it shows.
    OwnBuild,
    /// Direct capture of a head lit in PQ. `headless_pq`: a headless output it makes is in PQ.
    /// `plugin`: a capture is in the head's colour only for a host our capture plugin answers.
    Direct { headless_pq: bool, plugin: bool },
    /// The capturer's own answer. `sdr10`: the capturer composes 10-bit SDR.
    Capturer { sdr10: bool },
}

impl Hdr {
    /// HDR comes from our own build of the compositor.
    pub fn is_own_build(self) -> bool {
        matches!(self, Hdr::OwnBuild)
    }

    /// HDR comes from direct capture of a head lit in PQ.
    pub fn captured_directly(self) -> bool {
        matches!(self, Hdr::Direct { .. })
    }

    /// A headless output the compositor makes is lit in PQ.
    pub fn headless_in_pq(self) -> bool {
        matches!(
            self,
            Hdr::Direct {
                headless_pq: true,
                ..
            }
        )
    }

    /// A capture is in the head's colour only for a host our capture plugin answers.
    pub fn needs_capture_plugin(self) -> bool {
        matches!(self, Hdr::Direct { plugin: true, .. })
    }

    /// The capturer composes 10-bit SDR itself.
    pub fn sdr10_from_capturer(self) -> bool {
        matches!(self, Hdr::Capturer { sdr10: true })
    }

    /// The source names the HDR state of what it shows, so the stream follows the content.
    pub fn follows_content(self) -> bool {
        matches!(self, Hdr::OwnBuild)
    }
}

/// What a config reload of the compositor does to the heads an `exclusive` session switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reload {
    /// It lights them again, and the host switches them off again.
    Reapplied,
    /// It lights them again, and nothing watches for the reload.
    Relights,
    /// Nothing for the host to do: a reload does not light them, or no head is switched off.
    Nothing,
}

impl Reload {
    /// A reload lights the heads again and the host does not switch them off again.
    pub fn relights_unwatched(self) -> bool {
        matches!(self, Reload::Relights)
    }
}

/// Where a game lease finds the game's window.
#[derive(Clone, Copy)]
pub enum WindowList {
    /// The compositor's own list of toplevel windows. `names_head`: it says which head each
    /// window is on.
    Toplevels { names_head: bool },
    /// The focused-app atom, which names a Steam title's app id.
    FocusAtom,
    /// Nowhere the host reads on this compositor.
    None,
}

/// How the pointer reaches a session's stream.
#[derive(Clone, Copy)]
pub enum Pointer {
    /// The compositor paints it into the stream, or hands it over as cursor metadata.
    Painted,
    /// Cursor metadata only: the host draws it.
    Metadata,
    /// A seat of its own: the capture carries no cursor metadata, the host reads the pointer
    /// from the nested Xwayland, and the nested seat owns it.
    OwnSeat,
}

impl Pointer {
    /// The capture carries the pointer as cursor metadata.
    pub fn carries_metadata(self) -> bool {
        match self {
            Pointer::Painted | Pointer::Metadata => true,
            Pointer::OwnSeat => false,
        }
    }

    /// The pointer has a seat of its own, which the host reads and never parks.
    pub fn has_own_seat(self) -> bool {
        matches!(self, Pointer::OwnSeat)
    }

    /// The compositor can paint the pointer into the stream itself.
    pub fn paints_in(self) -> bool {
        matches!(self, Pointer::Painted)
    }
}

/// The order the desktop sniff reads names in: a desktop that names two compositors takes the
/// one read first, wherever it stands in the name. niri is read before GNOME, as a niri session
/// may say both.
const SNIFF_ORDER: [Compositor; 8] = [
    Compositor::Niri,
    Compositor::Umbriel,
    Compositor::Mango,
    Compositor::Aqueous,
    Compositor::Kwin,
    Compositor::Mutter,
    Compositor::Hyprland,
    Compositor::Wlroots,
];

/// The refresh rates a compositor's virtual display runs.
enum Rates {
    /// The rate asked, fraction and all.
    Exact,
    /// Whole hertz only.
    Whole,
    /// What the installed build or driver answers.
    Probed(fn() -> bool),
}

impl Compositor {
    /// The only place a compositor's answers are written: one row each.
    fn facts(self) -> &'static Facts {
        match self {
            Compositor::Kwin => &Facts {
                pref: CompositorPref::Kwin,
                id: "kwin",
                display_name: "kwin",
                label: "KWin / KDE Plasma",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopKde),
                comm: &["kwin_wayland"],
                xdg: &["KDE"],
                // libei input rides the RemoteDesktop portal, which picks its backend by the
                // `XDG_CURRENT_DESKTOP` it started under. Plasma 5.24 and later name the KDE
                // backend's unit `plasma-xdg-desktop-portal-kde`.
                restarts_portal: &[
                    "plasma-xdg-desktop-portal-kde.service",
                    "xdg-desktop-portal-kde.service",
                    "xdg-desktop-portal.service",
                ],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: true,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: true,
                launch_workspace: false,
                scale: Order::FitsUnlessSetByHand,
                // KWin brings an output back where it last had it among the same outputs.
                placing: Placing {
                    places: true,
                    holds_others: false,
                    brings_back: true,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                reload: Reload::Nothing,
            },
            Compositor::Gamescope => &Facts {
                pref: CompositorPref::Gamescope,
                id: "gamescope",
                display_name: "gamescope",
                label: "gamescope",
                os: Os::Linux,
                session: Session::Nested(ActiveKind::Gaming),
                comm: &["gamescope", "gamescope-wl"],
                // Found by its process alone: the desktop sniff names no gamescope.
                xdg: &[],
                restarts_portal: &[],
                output: Output::Game,
                pointer: Pointer::OwnSeat,
                // Its clients send the pen as touch.
                pen: false,
                own_clipboard: true,
                windows: WindowList::FocusAtom,
                hdr: Hdr::OwnBuild,
                settles_env: false,
                // Its exclusive darken is a panel hold, not the list.
                keep_monitors: false,
                #[cfg(target_os = "linux")]
                rates: Rates::Probed(gamescope::gamescope_runs_exact_rates),
                #[cfg(not(target_os = "linux"))]
                rates: Rates::Whole,
                primary: false,
                launch_workspace: false,
                scale: Order::TellsSize,
                // One output: nothing to place.
                placing: Placing {
                    places: false,
                    holds_others: false,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                reload: Reload::Nothing,
            },
            Compositor::Mutter => &Facts {
                pref: CompositorPref::Mutter,
                id: "mutter",
                display_name: "mutter",
                label: "Mutter / GNOME",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopGnome),
                comm: &["gnome-shell"],
                xdg: &["GNOME"],
                // Input takes Mutter's own EIS, so no portal reads the environment.
                restarts_portal: &[],
                output: Output::Many,
                // A virtual stream drops the software cursor (mutter#4939).
                pointer: Pointer::Metadata,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: false },
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: true,
                // Mutter's sole-monitor config never reads the list.
                keep_monitors: false,
                rates: Rates::Exact,
                primary: true,
                launch_workspace: false,
                scale: Order::SavedThenOperatorsThenFits,
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                reload: Reload::Nothing,
            },
            Compositor::Wlroots => &Facts {
                pref: CompositorPref::Wlroots,
                id: "wlroots",
                display_name: "wlroots",
                label: "wlroots (Sway)",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopWlroots),
                // scroll is a sway fork: sway IPC over `scrollmsg` and a `scroll-ipc.*` socket.
                comm: &["sway", "river", "scroll"],
                xdg: &["SWAY", "SCROLL", "WLROOTS"],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                hdr: Hdr::Direct {
                    headless_pq: false,
                    plugin: false,
                },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::FitsAtOne,
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                // The host watches for the reload and switches them off again.
                reload: Reload::Reapplied,
            },
            Compositor::Hyprland => &Facts {
                pref: CompositorPref::Hyprland,
                id: "hyprland",
                display_name: "hyprland",
                label: "Hyprland",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopHyprland),
                comm: &["Hyprland", "hyprland"],
                xdg: &["HYPRLAND"],
                // xdph's ScreenCast may still hold the old Wayland display and instance.
                restarts_portal: &[
                    "xdg-desktop-portal-hyprland.service",
                    "xdg-desktop-portal.service",
                ],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                hdr: Hdr::Direct {
                    headless_pq: true,
                    plugin: true,
                },
                // Its portal restarts, but a switch never settles it.
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::FitsInSteps(120),
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                reload: Reload::Reapplied,
            },
            Compositor::Niri => &Facts {
                pref: CompositorPref::Niri,
                id: "niri",
                display_name: "niri",
                label: "niri",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopNiri),
                // biri is the niri fork with virtual outputs; `biri-altinstall` keeps its own name.
                comm: &["niri", "biri"],
                xdg: &["NIRI"],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::OperatorsThenFitsAtOne,
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                shares: true,
                reload: Reload::Reapplied,
            },
            Compositor::Umbriel => &Facts {
                pref: CompositorPref::Umbriel,
                id: "umbriel",
                display_name: "umbriel",
                label: "Umbriel",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopUmbriel),
                comm: &["umbriel"],
                xdg: &["UMBRIEL"],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                // It captures directly but answers as the capturer does.
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::TakesNone,
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                // Captured directly: there is no node to give a second session.
                shares: false,
                // A reload lights them again, and the host does not watch for one.
                reload: Reload::Relights,
            },
            Compositor::Mango => &Facts {
                pref: CompositorPref::Mango,
                id: "mango",
                display_name: "mango",
                label: "mango",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopMango),
                comm: &["mango"],
                xdg: &["MANGO"],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                // It captures directly but answers as the capturer does.
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::TakesNone,
                // mango places its outputs itself and ignores a place that does not change.
                placing: Placing {
                    places: false,
                    holds_others: false,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                // Captured directly: there is no node to give a second session.
                shares: false,
                reload: Reload::Relights,
            },
            Compositor::Aqueous => &Facts {
                pref: CompositorPref::Aqueous,
                id: "aqueous",
                display_name: "aqueous",
                label: "Aqueous",
                os: Os::Linux,
                session: Session::Desktop(ActiveKind::DesktopAqueous),
                comm: &["aqueous"],
                // A session with the Pearl shell says `Pearl:Aqueous`.
                xdg: &["AQUEOUS"],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Painted,
                pen: true,
                own_clipboard: false,
                windows: WindowList::Toplevels { names_head: true },
                // It captures directly but answers as the capturer does.
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Exact,
                primary: false,
                launch_workspace: true,
                scale: Order::TakesNone,
                placing: Placing {
                    places: true,
                    holds_others: true,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: false,
                },
                // Captured directly: there is no node to give a second session.
                shares: false,
                // A reload lights a head `outputs.toml` enables, and the host does not watch.
                reload: Reload::Relights,
            },
            Compositor::Windows => &Facts {
                pref: CompositorPref::Windows,
                id: "windows",
                // The display driver's name, which the registry and the journal key on.
                display_name: "pf-vdisplay",
                label: "Windows virtual display",
                os: Os::Windows,
                session: Session::System,
                comm: &[],
                xdg: &[],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Metadata,
                pen: true,
                own_clipboard: false,
                windows: WindowList::None,
                hdr: Hdr::Capturer { sdr10: true },
                settles_env: false,
                // The display driver never reads the list.
                keep_monitors: false,
                #[cfg(target_os = "windows")]
                rates: Rates::Probed(manager::runs_exact_rates),
                #[cfg(not(target_os = "windows"))]
                rates: Rates::Whole,
                primary: true,
                launch_workspace: false,
                scale: Order::Saved,
                // A path the apply does not name stays. The host applies without saving, so
                // Windows brings a set back to its own saved place, not the pass's. The display
                // at (0,0) is primary, and every display is positioned in pixels.
                placing: Placing {
                    places: true,
                    holds_others: false,
                    brings_back: false,
                    in_pixels: true,
                    origin_is_primary: true,
                },
                // A joiner takes a hold on the display inside `create`.
                shares: true,
                reload: Reload::Nothing,
            },
            #[cfg(target_os = "macos")]
            Compositor::MacOs => &Facts {
                // No wire byte names macOS: the Welcome echoes `Auto`.
                pref: CompositorPref::Auto,
                id: "macos",
                display_name: "macos",
                label: "macOS display",
                os: Os::Mac,
                session: Session::System,
                comm: &[],
                xdg: &[],
                restarts_portal: &[],
                output: Output::Many,
                pointer: Pointer::Metadata,
                pen: true,
                own_clipboard: false,
                windows: WindowList::None,
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
                keep_monitors: true,
                rates: Rates::Whole,
                primary: true,
                launch_workspace: false,
                scale: Order::Backing,
                // macOS picks a device's first screen's place, and the pass places the further
                // screens around it. Points, not pixels. The origin is the main display's place.
                placing: Placing {
                    places: true,
                    holds_others: false,
                    brings_back: false,
                    in_pixels: false,
                    origin_is_primary: true,
                },
                // `create` hands the joiner the first live display.
                shares: true,
                reload: Reload::Nothing,
            },
        }
    }

    /// Wire and management id: the [`CompositorPref`] spelling, and `macos` on macOS, which has
    /// no wire byte.
    pub fn id(self) -> &'static str {
        self.facts().id
    }

    /// True unless the host starts this compositor itself, as it does gamescope. A desktop
    /// backend attaches over IPC; with no compositor running, `create` can only fail.
    pub fn needs_live_session(self) -> bool {
        !matches!(self.facts().session, Session::Nested(_))
    }

    /// Keeps a `keep_monitors` head lit under `exclusive`: its exclusive path filters through
    /// `monitors::darkens`.
    pub fn honours_keep_monitors(self) -> bool {
        self.facts().keep_monitors
    }

    /// Runs its virtual display at a rate that is not whole hertz, 59.94 Hz say. Any other is
    /// asked for whole hertz and a session on it is told so, so its modes compare as whole ones.
    pub fn runs_fractional_rates(self) -> bool {
        match self.facts().rates {
            Rates::Exact => true,
            Rates::Whole => false,
            Rates::Probed(probe) => probe(),
        }
    }

    /// Makes the streamed screen the desktop's main one under `primary`. The tiling backends
    /// only focus it, so there `primary` is `extend` (`exclusive_wanted`).
    pub fn has_primary(self) -> bool {
        self.facts().primary
    }

    /// Puts a launch on a workspace of its own (`claim_workspace`).
    pub fn places_launch_workspace(self) -> bool {
        self.facts().launch_workspace
    }

    /// Starts a device's first screen at the scale the console set for it, and a further screen
    /// at none. On Mutter a scale set in the desktop wins over the console's; on niri the
    /// console's wins over one from niri's config. A Windows host only puts the screen back at
    /// the scale it was left at; KWin gives every virtual output streamed alone one shared scale.
    pub fn applies_device_scale(self) -> bool {
        self.facts().scale.reads_operators()
    }

    pub fn label(self) -> &'static str {
        self.facts().label
    }

    pub fn as_pref(self) -> CompositorPref {
        self.facts().pref
    }

    /// How a session on it comes to be.
    pub fn session(self) -> Session {
        self.facts().session
    }

    /// The outputs it gives a session.
    pub fn output(self) -> Output {
        self.facts().output
    }

    /// How the pointer reaches a session's stream.
    pub fn pointer(self) -> Pointer {
        self.facts().pointer
    }

    /// It reads the uinput tablet the pen lands on.
    pub fn pen_reaches(self) -> bool {
        self.facts().pen
    }

    /// It keeps a clipboard of its own, on its Xwayland, where every other compositor shares
    /// the session's.
    pub fn has_own_clipboard(self) -> bool {
        self.facts().own_clipboard
    }

    /// Where a game lease finds the game's window on it.
    pub fn windows(self) -> WindowList {
        self.facts().windows
    }

    /// Its window list says which head each window is on.
    pub fn names_window_heads(self) -> bool {
        matches!(self.windows(), WindowList::Toplevels { names_head: true })
    }

    /// Where its HDR answer comes from, before a display exists.
    pub fn hdr(self) -> Hdr {
        self.facts().hdr
    }

    /// A switch onto it pushes its environment into the user manager and portal. Not the
    /// portal restart list: a compositor can have portal units and no settle.
    pub fn settles_env(self) -> bool {
        self.facts().settles_env
    }

    /// How the arrangement pass places a display it makes among the desktop's outputs.
    pub fn placing(self) -> Placing {
        self.facts().placing
    }

    /// A second session can join a live display of it.
    pub fn shares(self) -> bool {
        self.facts().shares
    }

    /// What a config reload does to the heads its `exclusive` sessions switched off.
    pub fn reload(self) -> Reload {
        self.facts().reload
    }

    /// Process names a live session of it runs under.
    pub(crate) fn comm(self) -> &'static [&'static str] {
        self.facts().comm
    }

    /// Portal units a switch to it restarts, in restart order.
    pub(crate) fn restarts_portal(self) -> &'static [&'static str] {
        self.facts().restarts_portal
    }

    /// `Wlroots` names the exact backend here; `pick_compositor` (host `native`) widens it
    /// to Hyprland too, because clients before the Hyprland byte sent it for both.
    pub fn from_pref(p: punktfunk_core::CompositorPref) -> Option<Compositor> {
        use punktfunk_core::CompositorPref as P;
        Some(match p {
            P::Auto => return None,
            P::Kwin => Compositor::Kwin,
            P::Wlroots => Compositor::Wlroots,
            P::Mutter => Compositor::Mutter,
            P::Gamescope => Compositor::Gamescope,
            P::Hyprland => Compositor::Hyprland,
            P::Niri => Compositor::Niri,
            P::Umbriel => Compositor::Umbriel,
            P::Mango => Compositor::Mango,
            P::Aqueous => Compositor::Aqueous,
            P::Windows => Compositor::Windows,
        })
    }

    /// The backend a pin names, in every spelling [`CompositorPref::from_name`] takes. `None` for
    /// `auto`, `detect`, `default` and `windows`, which name no backend, and for any other text.
    /// `PUNKTFUNK_COMPOSITOR` and the `compositor` of an `apps.json` entry are pins.
    pub fn from_pin(v: &str) -> Option<Compositor> {
        use punktfunk_core::CompositorPref as P;
        match P::from_name(v)? {
            P::Auto | P::Windows => None,
            named => Compositor::from_pref(named),
        }
    }

    /// Every Linux compositor, in the order core declares their names: the `/compositors` order.
    pub fn all() -> Vec<Compositor> {
        CompositorPref::ALL
            .iter()
            .filter_map(|&p| Compositor::from_pref(p))
            .filter(|c| matches!(c.facts().os, Os::Linux))
            .collect()
    }
}

/// What one display is: a virtual display of a compositor's own, or a mirror of one of its
/// heads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayKind {
    Own(Compositor),
    Mirror(Compositor),
}

/// A compositor's own virtual display.
impl From<Compositor> for DisplayKind {
    fn from(c: Compositor) -> Self {
        DisplayKind::Own(c)
    }
}

impl DisplayKind {
    /// The compositor that produces the display's stream.
    pub fn compositor(self) -> Compositor {
        match self {
            DisplayKind::Own(c) | DisplayKind::Mirror(c) => c,
        }
    }

    /// The name a display goes by: a registry key, a journal and a log field. A mirror is
    /// `mirror` on every compositor.
    pub fn name(self) -> &'static str {
        match self {
            DisplayKind::Own(c) => c.facts().display_name,
            DisplayKind::Mirror(_) => "mirror",
        }
    }

    /// How the arrangement pass places the display among the desktop's outputs. A mirror is a
    /// head already placed, and the pass knows nothing of it.
    pub fn placing(self) -> Placing {
        match self {
            DisplayKind::Own(c) => c.placing(),
            DisplayKind::Mirror(_) => Placing {
                places: false,
                holds_others: false,
                brings_back: false,
                in_pixels: false,
                origin_is_primary: false,
            },
        }
    }

    /// A second session can join the display while it is live. A mirror streams one head and
    /// shares nothing.
    pub fn shares(self) -> bool {
        match self {
            DisplayKind::Own(c) => c.shares(),
            DisplayKind::Mirror(_) => false,
        }
    }

    /// What a config reload does to the heads this display's `exclusive` session switched off.
    /// A mirror switches none off.
    pub fn reload(self) -> Reload {
        match self {
            DisplayKind::Own(c) => c.reload(),
            DisplayKind::Mirror(_) => Reload::Nothing,
        }
    }

    /// Whether the display runs at a rate that is not whole hertz, 59.94 Hz say. A mirrored
    /// head is asked for no rate and runs its own, so it is asked for whole hertz.
    pub fn runs_fractional_rates(self) -> bool {
        match self {
            DisplayKind::Own(c) => c.runs_fractional_rates(),
            DisplayKind::Mirror(_) => false,
        }
    }

    /// Whether the display is a head of the compositor's, mirrored, and not one of its own.
    pub fn mirrors(self) -> bool {
        matches!(self, DisplayKind::Mirror(_))
    }

    /// How a new screen of the display gets its scale. A mirrored head keeps the scale it has.
    pub(crate) fn scale_order(self) -> Order {
        match self {
            DisplayKind::Own(c) => c.facts().scale,
            DisplayKind::Mirror(_) => Order::TakesNone,
        }
    }
}

/// Backends usable now: gamescope if its binary exists, plus the live or pinned
/// session's compositor. **Not cheap, not memoized** — re-walks `/proc`, and
/// unexempted probes fork `gamescope --version` or do a Wayland/D-Bus roundtrip.
/// Cache if this is a hot path; do not block the async runtime.
///
/// Live/pinned session wins over each backend's env-reading probe. Those probes
/// miss a host started outside the session; the session is stored only by a connect
/// or [`detect`] ([`apply_session_env`]). Listing a live-but-ungranted KWin and failing at
/// `create` beats "no usable compositor" on a box that is running KDE.
pub fn available() -> Vec<Compositor> {
    #[cfg(target_os = "linux")]
    {
        let live = compositor_for_kind(detect_active_session().kind);
        // Operator pin is what `detect` returns and what the host drives.
        let pinned = pf_host_config::config()
            .compositor
            .as_deref()
            .and_then(Compositor::from_pin);
        Compositor::all()
            .into_iter()
            .filter(|&c| {
                // Live or pinned ⇒ usable without the env-reading probe. KWin's probe also
                // checks the `zkde_screencast` grant; listing an ungranted KWin and failing
                // at create beats "no usable compositor" on a running KDE box.
                live == Some(c)
                    || pinned == Some(c)
                    || match c {
                        Compositor::Kwin => kwin::is_available(),
                        Compositor::Gamescope => gamescope::is_available(),
                        Compositor::Mutter => mutter::is_available(),
                        Compositor::Wlroots => wlroots::is_available(),
                        Compositor::Hyprland => hyprland::is_available(),
                        Compositor::Niri => niri::is_available(),
                        Compositor::Umbriel => umbriel::is_available(),
                        Compositor::Mango => mango::is_available(),
                        Compositor::Aqueous => aqueous::is_available(),
                        Compositor::Windows => false,
                    }
            })
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Compositor to drive: `PUNKTFUNK_COMPOSITOR` pin, else the live session
/// ([`detect_active_session`]), else a last-resort read of the stored session's
/// `XDG_CURRENT_DESKTOP` ([`pf_host_config::session::current_desktop`]).
///
/// A live session is stored as a connect stores it. A unit started before its desktop
/// inherits no `WAYLAND_DISPLAY`, so the console's reads would otherwise reach no
/// compositor until a client connects. A macOS host is always [`Compositor::MacOs`].
pub fn detect() -> Result<Compositor> {
    #[cfg(target_os = "macos")]
    {
        Ok(Compositor::MacOs)
    }
    // Variants are Linux backends. Off Linux, do not fall through to the XDG
    // sniff: `mgmt/display.rs` puts that error verbatim on `/display/monitors`.
    // The operator pin is gated with it — a Wayland name cannot be honoured here.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        anyhow::bail!(
            "compositor detection is Linux-only; on {} the host enumerates displays through the OS \
             display API instead (`vdisplay::monitors::list_windows`)",
            std::env::consts::OS
        )
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(v) = pf_host_config::config().compositor.as_deref() {
            return Compositor::from_pin(v).ok_or_else(|| unknown_pin_error(v));
        }
        let active = detect_active_session();
        if let Some(c) = compositor_for_kind(active.kind) {
            apply_session_env(&active);
            return Ok(c);
        }
        if let Some(desktop) = unsupported_desktop() {
            return Err(desktop.into());
        }
        let desktop = pf_host_config::session::current_desktop()
            .unwrap_or_default()
            .to_ascii_uppercase();
        compositor_from_xdg(&desktop)
    }
}

/// A desktop whose compositor can't create a virtual display. Its library games still stream,
/// each in a gamescope the host starts.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedDesktop {
    /// The desktop's own name, as a person reads it.
    pub name: &'static str,
    /// Its compositor's process name.
    comm: &'static str,
    /// Its name in `XDG_CURRENT_DESKTOP`, in upper case.
    xdg: &'static str,
    /// What works on it.
    docs: &'static str,
}

#[cfg(target_os = "linux")]
impl UnsupportedDesktop {
    pub const COSMIC: Self = UnsupportedDesktop {
        name: "COSMIC",
        comm: "cosmic-comp",
        xdg: "COSMIC",
        docs: "https://docs.punktfunk.unom.io/docs/cosmic",
    };
    const CINNAMON: Self = UnsupportedDesktop {
        name: "Cinnamon",
        comm: "cinnamon",
        xdg: "CINNAMON",
        docs: "https://docs.punktfunk.unom.io/docs/debian#cinnamon-linux-mint-and-lmde",
    };

    /// The one that `is` says yes to.
    fn find(is: impl Fn(&Self) -> bool) -> Option<Self> {
        [Self::COSMIC, Self::CINNAMON].into_iter().find(is)
    }
}

#[cfg(target_os = "linux")]
impl std::fmt::Display for UnsupportedDesktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} can't create a virtual display, so its desktop can't be streamed. Library games \
             can, through gamescope. See {}",
            self.name, self.docs
        )
    }
}

#[cfg(target_os = "linux")]
impl std::error::Error for UnsupportedDesktop {}

/// The [`UnsupportedDesktop`] this user runs. It says nothing of a desktop that streams, so ask
/// [`detect_active_session`] first.
#[cfg(target_os = "linux")]
pub fn unsupported_desktop() -> Option<UnsupportedDesktop> {
    crate::proc::own_pids()
        .filter_map(|(_, path)| crate::proc::match_name(&path))
        .find_map(|comm| UnsupportedDesktop::find(|d| d.comm == comm))
}

/// The live session's compositor, where one is found. Windows has one and detects nothing.
pub fn live_compositor() -> Option<Compositor> {
    #[cfg(windows)]
    return Some(Compositor::Windows);
    #[cfg(not(windows))]
    detect().ok()
}

/// The backend `probe-compositor` checks: [`detect`]'s answer, except on Windows. Windows has one
/// backend, the virtual-display driver, and [`detect`] refuses there.
pub fn to_probe() -> Result<Compositor> {
    #[cfg(target_os = "windows")]
    {
        Ok(Compositor::Windows)
    }
    #[cfg(not(target_os = "windows"))]
    {
        detect()
    }
}

/// The backend [`detect`] picks from the pin or the live session, read without storing the
/// session: for wording an error after the fact.
#[cfg(target_os = "linux")]
pub fn in_use() -> Option<Compositor> {
    match pf_host_config::config().compositor.as_deref() {
        Some(v) => Compositor::from_pin(v),
        None => compositor_for_kind(detect_active_session().kind),
    }
}

/// Error for a `PUNKTFUNK_COMPOSITOR` value that names no backend. The list names each backend
/// once, by its own name.
///
/// `cinnamon`/`muffin` get their own answer: the bare list invites `mutter`
/// (Muffin is a Mutter fork), which then fails inside `org.gnome.Mutter.ScreenCast`.
/// There is no working desktop value; name the gamescope route instead.
#[cfg(target_os = "linux")]
fn unknown_pin_error(v: &str) -> anyhow::Error {
    if matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "cinnamon" | "muffin"
    ) {
        return anyhow::anyhow!(
            "PUNKTFUNK_COMPOSITOR='{v}' names no backend — Muffin has no virtual-output API and \
             'mutter' does not substitute for it (Muffin is a Mutter fork that serves none of \
             `RecordVirtual`). Use PUNKTFUNK_COMPOSITOR=gamescope. See \
             https://docs.punktfunk.unom.io/docs/debian#cinnamon-linux-mint-and-lmde"
        );
    }
    let accepted = punktfunk_core::CompositorPref::ALL
        .iter()
        .map(|p| p.as_str())
        .filter(|name| Compositor::from_pin(name).is_some())
        .collect::<Vec<_>>()
        .join("|");
    anyhow::anyhow!("unknown PUNKTFUNK_COMPOSITOR '{v}' ({accepted})")
}

/// The compositor an uppercased `XDG_CURRENT_DESKTOP` names, read in [`SNIFF_ORDER`]. Pure, so
/// its error branches test without the process environment. [`detect`] calls it last, after
/// the pin and the live session.
#[cfg(target_os = "linux")]
fn compositor_from_xdg(desktop: &str) -> Result<Compositor> {
    // Before the sniff: a Cinnamon session can advertise GNOME too, would match it, get Mutter,
    // and fail inside `org.gnome.Mutter.ScreenCast`.
    if let Some(d) = UnsupportedDesktop::find(|d| desktop.contains(d.xdg)) {
        return Err(d.into());
    }
    SNIFF_ORDER
        .into_iter()
        .find(|c| c.facts().xdg.iter().any(|name| desktop.contains(name)))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "compositor not detected: no live graphical session for this uid and \
                 XDG_CURRENT_DESKTOP='{desktop}'; set PUNKTFUNK_COMPOSITOR"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn xdg_sniff_maps_known_desktops() {
        assert_eq!(compositor_from_xdg("KDE").unwrap(), Compositor::Kwin);
        assert_eq!(compositor_from_xdg("GNOME").unwrap(), Compositor::Mutter);
        assert_eq!(
            compositor_from_xdg("UBUNTU:GNOME").unwrap(),
            Compositor::Mutter
        );
        assert_eq!(
            compositor_from_xdg("HYPRLAND").unwrap(),
            Compositor::Hyprland
        );
        assert_eq!(compositor_from_xdg("SWAY").unwrap(), Compositor::Wlroots);
        assert_eq!(compositor_from_xdg("SCROLL").unwrap(), Compositor::Wlroots);
        assert_eq!(compositor_from_xdg("NIRI").unwrap(), Compositor::Niri);
        assert_eq!(compositor_from_xdg("NIRI:GNOME").unwrap(), Compositor::Niri);
        assert_eq!(compositor_from_xdg("UMBRIEL").unwrap(), Compositor::Umbriel);
        assert_eq!(compositor_from_xdg("MANGO").unwrap(), Compositor::Mango);
        assert_eq!(compositor_from_xdg("AQUEOUS").unwrap(), Compositor::Aqueous);
        assert_eq!(
            compositor_from_xdg("PEARL:AQUEOUS").unwrap(),
            Compositor::Aqueous
        );
    }

    /// The operator pin and the wire byte both name Umbriel.
    #[test]
    fn umbriel_is_named_by_its_pin_and_its_byte() {
        assert_eq!(Compositor::from_pin(" Umbriel "), Some(Compositor::Umbriel));
        let byte = punktfunk_core::CompositorPref::from_u8(8);
        assert_eq!(Compositor::from_pref(byte), Some(Compositor::Umbriel));
        assert_eq!(Compositor::Umbriel.id(), "umbriel");
        assert!(Compositor::all().contains(&Compositor::Umbriel));
    }

    /// mango: its pin under each project name, the wire byte, and the desk integration it
    /// implements.
    #[test]
    fn mango_is_named_by_its_pin_and_its_byte() {
        for pin in ["mango", " MangoWM ", "mangowc"] {
            assert_eq!(Compositor::from_pin(pin), Some(Compositor::Mango), "{pin}");
        }
        let byte = punktfunk_core::CompositorPref::from_u8(9);
        assert_eq!(Compositor::from_pref(byte), Some(Compositor::Mango));
        assert_eq!(Compositor::Mango.id(), "mango");
        assert!(Compositor::all().contains(&Compositor::Mango));
        assert!(Compositor::Mango.honours_keep_monitors());
        assert!(Compositor::Mango.places_launch_workspace());
        assert!(DisplayKind::Own(Compositor::Mango).runs_fractional_rates());
    }

    /// Aqueous: its pin, the wire byte, and the desk integration it implements.
    #[test]
    fn aqueous_is_named_by_its_pin_and_its_byte() {
        assert_eq!(Compositor::from_pin(" Aqueous "), Some(Compositor::Aqueous));
        let byte = punktfunk_core::CompositorPref::from_u8(10);
        assert_eq!(Compositor::from_pref(byte), Some(Compositor::Aqueous));
        assert_eq!(Compositor::Aqueous.id(), "aqueous");
        assert!(Compositor::all().contains(&Compositor::Aqueous));
        assert!(Compositor::Aqueous.honours_keep_monitors());
        assert!(Compositor::Aqueous.places_launch_workspace());
        assert!(DisplayKind::Own(Compositor::Aqueous).runs_fractional_rates());
    }

    /// No `PUNKTFUNK_COMPOSITOR` makes these desktops host a virtual display. The error must
    /// name the desktop and gamescope, by its desktop name and by its running compositor.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_without_virtual_displays_is_told_to_use_gamescope() {
        // Mint/LMDE set `X-Cinnamon`; the GNOME-compatibility token must not win.
        for (xdg, name) in [
            ("X-CINNAMON", "Cinnamon"),
            ("CINNAMON", "Cinnamon"),
            ("X-CINNAMON:GNOME-FLASHBACK", "Cinnamon"),
            ("COSMIC", "COSMIC"),
            ("POP:COSMIC", "COSMIC"),
        ] {
            let err = compositor_from_xdg(xdg).expect_err("it has no backend");
            let found = err.downcast_ref::<UnsupportedDesktop>().expect("typed");
            assert_eq!(found.name, name, "{xdg}");
            assert!(err.to_string().contains("gamescope"), "{err}");
        }
    }

    /// A script's process carries the script's name, so this one runs as `cosmic-comp`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_running_cosmic_is_found_by_its_compositor() {
        let (dir, _) = crate::fake::fake_tool("cosmic", "cosmic-comp", "read _\n");
        let mut child = std::process::Command::new(dir.join("cosmic-comp"))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("start the fake compositor");
        let found = unsupported_desktop();
        drop(child.stdin.take());
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.map(|d| d.name), Some("COSMIC"));
    }

    /// An explicit `cinnamon`/`muffin` pin must not list `mutter` (Muffin is a
    /// Mutter fork). A typo still gets the ordinary accepted-values list.
    #[cfg(target_os = "linux")]
    #[test]
    fn pinning_cinnamon_explains_instead_of_listing_backends() {
        for v in ["cinnamon", "Cinnamon", "muffin", " MUFFIN "] {
            let err = unknown_pin_error(v).to_string();
            assert!(err.contains("gamescope"), "no working route named: {err}");
            assert!(
                err.contains("Muffin"),
                "does not explain why it cannot work: {err}"
            );
        }
        let typo = unknown_pin_error("kwim").to_string();
        assert!(
            typo.contains("kwin|gamescope|mutter|wlroots|hyprland|niri|umbriel|mango"),
            "{typo}"
        );
        assert!(!typo.contains("Muffin"), "{typo}");
    }

    /// Unknown desktop keeps the generic advice; the Cinnamon arm must not swallow it.
    #[cfg(target_os = "linux")]
    #[test]
    fn unknown_desktop_keeps_the_generic_error() {
        let err = compositor_from_xdg("XFCE").unwrap_err().to_string();
        assert!(err.contains("PUNKTFUNK_COMPOSITOR"), "{err}");
        assert!(!err.contains("Muffin"), "{err}");
    }

    /// The console greys out a setting no backend here can honour; niri honours these three.
    #[test]
    fn niri_claims_the_desktop_integration_it_implements() {
        let niri = Compositor::Niri;
        assert!(niri.honours_keep_monitors());
        assert!(niri.places_launch_workspace());
        assert!(niri.applies_device_scale());
    }

    /// Umbriel honours the same two; it has no runtime scale action.
    #[test]
    fn umbriel_claims_the_desktop_integration_it_implements() {
        let umbriel = Compositor::Umbriel;
        assert!(umbriel.honours_keep_monitors());
        assert!(umbriel.places_launch_workspace());
        assert!(!umbriel.applies_device_scale());
    }

    /// Only the backends that can make the streamed screen the main one offer `primary`.
    #[test]
    fn primary_is_real_where_the_desktop_has_a_main_screen() {
        let with: Vec<_> = Compositor::all()
            .iter()
            .copied()
            .chain([Compositor::Windows])
            .filter(|c| c.has_primary())
            .collect();
        assert_eq!(
            with,
            [Compositor::Kwin, Compositor::Mutter, Compositor::Windows]
        );
    }

    /// What each compositor that exists on a Linux build answers, one row each. A row holds
    /// today's answer; a comment names the rule where a row differs from its neighbours.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_compositor_answers_as_it_does_today() {
        use Compositor::*;

        enum Rates {
            Fixed(bool),
            /// Asked of the installed gamescope build or display driver, under this backend name.
            Probed(&'static str),
        }
        struct Row {
            compositor: Compositor,
            needs_live_session: bool,
            honours_keep_monitors: bool,
            fractional_rates: Rates,
            has_primary: bool,
            places_launch_workspace: bool,
            applies_device_scale: bool,
            label: &'static str,
            id: &'static str,
            /// Index in `Compositor::all()`, `None` where the list leaves it out.
            position: Option<usize>,
            input_backend: &'static str,
            names_ours_conclusively: bool,
            /// The session kind a live instance shows as, and whether that is a desktop kind.
            session: Option<(ActiveKind, bool)>,
            restarts_portal: bool,
            shares_capture: bool,
            nested_on_spawn: bool,
        }

        let rows = [
            Row {
                compositor: Kwin,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: true,
                places_launch_workspace: false,
                // wanted: KWin gives every virtual output streamed alone one shared scale
                applies_device_scale: false,
                label: "KWin / KDE Plasma",
                id: "kwin",
                position: Some(0),
                input_backend: "kwin",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopKde, true)),
                restarts_portal: true,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Gamescope,
                // wanted: the one compositor the host starts from nothing
                needs_live_session: false,
                // wanted: its darken is a panel hold, not the list
                honours_keep_monitors: false,
                fractional_rates: Rates::Probed("gamescope"),
                has_primary: false,
                places_launch_workspace: false,
                applies_device_scale: false,
                label: "gamescope",
                id: "gamescope",
                // the order the /compositors list shows
                position: Some(1),
                input_backend: "gamescope",
                // wanted: it reports only the real DRM head, so a name proves nothing
                names_ours_conclusively: false,
                session: Some((ActiveKind::Gaming, false)),
                restarts_portal: false,
                // wanted: one PipeWire stream per spawn
                shares_capture: true,
                nested_on_spawn: true,
            },
            Row {
                compositor: Mutter,
                needs_live_session: true,
                // wanted: Mutter's sole-monitor config never reads the list
                honours_keep_monitors: false,
                fractional_rates: Rates::Fixed(true),
                has_primary: true,
                places_launch_workspace: false,
                // wanted: the scale order stays per compositor, and Mutter applies the device's
                applies_device_scale: true,
                label: "Mutter / GNOME",
                id: "mutter",
                position: Some(2),
                // wanted: neither fake_input nor wlr virtual input, so libei
                input_backend: "libei",
                // wanted: Mutter has no distinguishing output name
                names_ours_conclusively: false,
                session: Some((ActiveKind::DesktopGnome, true)),
                // wanted: GNOME uses Mutter's direct EIS, so no portal reads the environment
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Wlroots,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                // wanted: a tiling desktop only focuses the streamed screen
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                // wanted: River is detected and takes input, but this backend speaks only sway IPC
                label: "wlroots (Sway)",
                id: "wlroots",
                position: Some(3),
                input_backend: "wlr",
                // wanted: sway's `HEADLESS-N` includes its own
                names_ours_conclusively: false,
                session: Some((ActiveKind::DesktopWlroots, true)),
                // unexplained: it casts through a portal as Hyprland does and gets no restart
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Hyprland,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "Hyprland",
                id: "hyprland",
                position: Some(4),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopHyprland, true)),
                // accident: unreachable today, callers only switch to KWin or GNOME
                restarts_portal: true,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Niri,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                // wanted: the scale order stays per compositor, and niri applies the device's
                applies_device_scale: true,
                label: "niri",
                id: "niri",
                position: Some(5),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopNiri, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Umbriel,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "Umbriel",
                id: "umbriel",
                position: Some(6),
                // wanted: it maps absolute motion over the whole layout
                input_backend: "wlr-layout",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopUmbriel, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Mango,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "mango",
                id: "mango",
                position: Some(7),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopMango, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Aqueous,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "Aqueous",
                id: "aqueous",
                position: Some(8),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopAqueous, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Windows,
                needs_live_session: true,
                // wanted: the display driver never reads the list
                honours_keep_monitors: false,
                // wanted: its answer is what the installed driver runs
                fractional_rates: Rates::Probed("pf-vdisplay"),
                has_primary: true,
                places_launch_workspace: false,
                applies_device_scale: false,
                label: "Windows virtual display",
                id: "windows",
                // wanted: `all()` lists the Linux backends only
                position: None,
                input_backend: "windows",
                names_ours_conclusively: true,
                // wanted: no Linux session shows as Windows
                session: None,
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
        ];

        for c in Compositor::all() {
            assert!(rows.iter().any(|r| r.compositor == c), "{c:?} has no row");
        }
        for r in &rows {
            let c = r.compositor;
            assert_eq!(c.needs_live_session(), r.needs_live_session, "{c:?}");
            assert_eq!(c.honours_keep_monitors(), r.honours_keep_monitors, "{c:?}");
            match r.fractional_rates {
                Rates::Fixed(want) => assert_eq!(c.runs_fractional_rates(), want, "{c:?}"),
                Rates::Probed(name) => {
                    let own = DisplayKind::Own(c);
                    assert_eq!(own.name(), name, "{c:?}");
                    assert_eq!(
                        c.runs_fractional_rates(),
                        own.runs_fractional_rates(),
                        "{c:?}"
                    )
                }
            }
            assert_eq!(c.has_primary(), r.has_primary, "{c:?}");
            assert_eq!(
                c.places_launch_workspace(),
                r.places_launch_workspace,
                "{c:?}"
            );
            assert_eq!(c.applies_device_scale(), r.applies_device_scale, "{c:?}");
            assert_eq!(c.label(), r.label, "{c:?}");
            assert_eq!(c.id(), r.id, "{c:?}");
            let position = Compositor::all().iter().position(|&x| x == c);
            assert_eq!(position, r.position, "{c:?} in all()");
            assert_eq!(input_backend_id(c), r.input_backend, "{c:?}");
            assert_eq!(
                mirror::names_ours_conclusively(c),
                r.names_ours_conclusively,
                "{c:?}"
            );
            if let Some((kind, desktop)) = r.session {
                assert_eq!(compositor_for_kind(kind), Some(c), "{kind:?}");
                assert_eq!(session::is_desktop_kind(kind), desktop, "{kind:?}");
            }
            assert_eq!(
                !c.restarts_portal().is_empty(),
                r.restarts_portal,
                "{c:?} portal restart"
            );
            assert_eq!(
                admission::shares_capture(Some(c)),
                r.shares_capture,
                "{c:?}"
            );
            assert_eq!(
                launch_is_nested(c, Some(&GamescopeRoute::Spawn)),
                r.nested_on_spawn,
                "{c:?}"
            );
            if c != Gamescope {
                for own in [
                    OwnGamescope::Never,
                    OwnGamescope::NotWithSteam,
                    OwnGamescope::Always,
                ] {
                    assert!(resolve_gamescope_route(c, own).is_none(), "{c:?} {own:?}");
                }
            }
        }
        assert!(!admission::shares_capture(None));
    }

    /// What the host asks of each compositor, one row each. A column's value says what each
    /// read the host makes of it answers, and each read is checked against what the host reads.
    #[test]
    fn host_fact_rows() {
        use Compositor::*;

        enum Sess {
            Desktop,
            GameMode,
            System,
        }
        enum Out {
            Many,
            Game,
        }
        enum Ptr {
            Painted,
            Metadata,
            OwnSeat,
        }
        enum Clip {
            Session,
            OwnXwayland,
        }
        #[derive(Debug, PartialEq)]
        enum Win {
            Toplevels,
            FocusAtom,
            None,
        }
        enum Hdr {
            OwnBuild,
            Direct { headless_pq: bool, plugin: bool },
            Capturer { sdr10: bool },
        }
        struct Row {
            compositor: Compositor,
            session: Sess,
            output: Out,
            pointer: Ptr,
            pen: bool,
            clipboard: Clip,
            windows: Win,
            hdr: Hdr,
            settles_env: bool,
        }
        let rows = [
            Row {
                compositor: Kwin,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: true,
            },
            Row {
                compositor: Gamescope,
                session: Sess::GameMode,
                output: Out::Game,
                pointer: Ptr::OwnSeat,
                // wanted: its clients send the pen as touch
                pen: false,
                clipboard: Clip::OwnXwayland,
                windows: Win::FocusAtom,
                hdr: Hdr::OwnBuild,
                settles_env: false,
            },
            Row {
                compositor: Mutter,
                session: Sess::Desktop,
                output: Out::Many,
                // wanted: a virtual stream drops the software cursor (mutter#4939)
                pointer: Ptr::Metadata,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: true,
            },
            Row {
                compositor: Wlroots,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                hdr: Hdr::Direct {
                    headless_pq: false,
                    plugin: false,
                },
                settles_env: false,
            },
            Row {
                compositor: Hyprland,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                hdr: Hdr::Direct {
                    headless_pq: true,
                    plugin: true,
                },
                // accident: its row restarts Hyprland's portal, and a switch never settles it
                settles_env: false,
            },
            Row {
                compositor: Niri,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
            },
            Row {
                compositor: Umbriel,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                // accident: it captures directly and gets the capturer's answer
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
            },
            Row {
                compositor: Mango,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                // accident: it captures directly and gets the capturer's answer
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
            },
            Row {
                compositor: Aqueous,
                session: Sess::Desktop,
                output: Out::Many,
                pointer: Ptr::Painted,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::Toplevels,
                // accident: it captures directly and gets the capturer's answer
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
            },
            Row {
                compositor: Windows,
                session: Sess::System,
                output: Out::Many,
                pointer: Ptr::Metadata,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::None,
                hdr: Hdr::Capturer { sdr10: true },
                settles_env: false,
            },
            #[cfg(target_os = "macos")]
            Row {
                compositor: MacOs,
                session: Sess::System,
                output: Out::Many,
                pointer: Ptr::Metadata,
                pen: true,
                clipboard: Clip::Session,
                windows: Win::None,
                hdr: Hdr::Capturer { sdr10: false },
                settles_env: false,
            },
        ];

        let listed: Vec<Compositor> = CompositorPref::ALL
            .iter()
            .filter_map(|&p| Compositor::from_pref(p))
            .collect();
        for &c in &listed {
            assert!(rows.iter().any(|r| r.compositor == c), "{c:?} has no row");
        }
        // macOS has no wire value: its row is the one more on a macOS build.
        let macos = usize::from(cfg!(target_os = "macos"));
        assert_eq!(rows.len(), listed.len() + macos);

        // Each column's reads: what the host asks of the row, in the order the checks read it.
        let session_reads = |s: &Sess| match s {
            Sess::Desktop => [false, false, false],
            Sess::GameMode => [true, true, false],
            Sess::System => [false, false, true],
        };
        let pointer_reads = |p: &Ptr| match p {
            Ptr::Painted => [true, false, true],
            Ptr::Metadata => [true, false, false],
            Ptr::OwnSeat => [false, true, false],
        };
        let hdr_reads = |h: &Hdr| match *h {
            Hdr::OwnBuild => [true, false, false, false, true, false],
            Hdr::Direct {
                headless_pq,
                plugin,
            } => [false, true, headless_pq, false, false, plugin],
            Hdr::Capturer { sdr10 } => [false, false, false, sdr10, false, false],
        };
        for r in &rows {
            let c = r.compositor;
            // stands its own session up; a Game Mode of its own; the host OS's own desktop
            let session = [
                c.session().is_nested(),
                c.session().is_game_mode(),
                matches!(c.session(), Session::System),
            ];
            assert_eq!(session, session_reads(&r.session), "{c:?} session");
            // the game's one output
            let game = c.output().is_the_game();
            assert_eq!(game, matches!(r.output, Out::Game), "{c:?} output");
            // cursor metadata in the capture; a pointer seat of its own; paints it in
            let pointer = [
                c.pointer().carries_metadata(),
                c.pointer().has_own_seat(),
                c.pointer().paints_in(),
            ];
            assert_eq!(pointer, pointer_reads(&r.pointer), "{c:?} pointer");
            assert_eq!(c.pen_reaches(), r.pen, "{c:?} pen");
            let own_clipboard = c.has_own_clipboard();
            assert_eq!(
                own_clipboard,
                matches!(r.clipboard, Clip::OwnXwayland),
                "{c:?} clipboard"
            );
            let windows = match c.windows() {
                WindowList::Toplevels { .. } => Win::Toplevels,
                WindowList::FocusAtom => Win::FocusAtom,
                WindowList::None => Win::None,
            };
            assert_eq!(windows, r.windows, "{c:?} windows");
            // wanted: GNOME's extension tells no head
            let names_heads = r.windows == Win::Toplevels && !matches!(c, Mutter);
            assert_eq!(c.names_window_heads(), names_heads, "{c:?} window heads");
            // gamescope's own build; direct capture; a headless head made in PQ; 10-bit SDR
            // from the capturer; HDR follows the content; HDR needs our capture plugin
            let hdr = [
                c.hdr().is_own_build(),
                c.hdr().captured_directly(),
                c.hdr().headless_in_pq(),
                c.hdr().sdr10_from_capturer(),
                c.hdr().follows_content(),
                c.hdr().needs_capture_plugin(),
            ];
            assert_eq!(hdr, hdr_reads(&r.hdr), "{c:?} hdr");
            assert_eq!(c.settles_env(), r.settles_env, "{c:?} settles env");
        }
    }

    /// The `/compositors` list is `all()`, in this order.
    #[test]
    fn the_compositor_list_keeps_its_order() {
        use Compositor::*;
        assert_eq!(
            Compositor::all(),
            [Kwin, Gamescope, Mutter, Wlroots, Hyprland, Niri, Umbriel, Mango, Aqueous]
        );
    }

    /// The fractional-rate answer a display gives by its kind, for a caller that holds a display.
    #[test]
    fn the_fractional_rate_check_by_kind_answers_as_it_does_today() {
        use Compositor::*;
        for c in [
            Kwin, Mutter, Wlroots, Hyprland, Niri, Umbriel, Mango, Aqueous,
        ] {
            assert!(DisplayKind::Own(c).runs_fractional_rates(), "{c:?}");
        }
        // wanted: a mirror and macOS take whole hertz, a mirror of any compositor
        for c in Compositor::all().into_iter().chain([Windows]) {
            assert!(!DisplayKind::Mirror(c).runs_fractional_rates(), "{c:?}");
        }
        #[cfg(target_os = "macos")]
        assert!(!DisplayKind::Own(MacOs).runs_fractional_rates());
    }

    /// How the arrangement pass places each compositor's outputs, and a mirror of it. On Linux
    /// each backend answers the same through the trait.
    #[test]
    fn each_compositor_says_who_places_its_outputs() {
        use Compositor::*;
        // Places, holds the others, brings a set back, in pixels, the origin is primary.
        let p = |places, holds_others, brings_back, in_pixels, origin_is_primary| Placing {
            places,
            holds_others,
            brings_back,
            in_pixels,
            origin_is_primary,
        };
        let by_compositor = p(false, false, false, false, false);
        let table = [
            (Kwin, p(true, false, true, false, false)),
            (Gamescope, by_compositor),
            (Mutter, p(true, true, false, false, false)),
            (Wlroots, p(true, true, false, false, false)),
            (Hyprland, p(true, true, false, false, false)),
            (Niri, p(true, true, false, false, false)),
            (Umbriel, p(true, true, false, false, false)),
            (Mango, by_compositor),
            (Aqueous, p(true, true, false, false, false)),
        ];
        assert_eq!(table.map(|(c, _)| c).to_vec(), Compositor::all());
        let windows = p(true, false, false, true, true);
        for (c, want) in table.into_iter().chain([(Windows, windows)]) {
            assert_eq!(c.placing(), want, "{c:?}");
            assert_eq!(DisplayKind::Own(c).placing(), want, "{c:?}");
            assert_eq!(
                DisplayKind::Mirror(c).placing(),
                by_compositor,
                "mirror of {c:?}"
            );
        }
        #[cfg(target_os = "macos")]
        assert_eq!(MacOs.placing(), p(true, false, false, false, true));
        #[cfg(target_os = "linux")]
        for (c, want) in table {
            let own = crate::backend(c).unwrap();
            assert_eq!(own.placing(), want, "{c:?} through its backend");
            let mirror = crate::open_mirror(c, "HDMI-A-1").unwrap();
            assert_eq!(
                mirror.placing(),
                by_compositor,
                "mirror of {c:?} through its backend"
            );
        }
    }

    /// Which compositors let a second session join a live display. On Linux a backend keeps the
    /// ask exactly where its row says it can share, and a mirror keeps none.
    #[test]
    fn each_compositor_says_whether_a_live_display_can_be_shared() {
        use Compositor::*;
        let table = [
            (Kwin, true),
            (Gamescope, true),
            (Mutter, true),
            (Wlroots, true),
            (Hyprland, true),
            (Niri, true),
            (Umbriel, false),
            (Mango, false),
            (Aqueous, false),
        ];
        assert_eq!(table.map(|(c, _)| c).to_vec(), Compositor::all());
        for (c, want) in table.into_iter().chain([(Windows, true)]) {
            assert_eq!(c.shares(), want, "{c:?}");
            assert_eq!(DisplayKind::Own(c).shares(), want, "{c:?}");
            assert!(!DisplayKind::Mirror(c).shares(), "mirror of {c:?}");
        }
        #[cfg(target_os = "macos")]
        assert!(MacOs.shares());
        #[cfg(target_os = "linux")]
        for (c, want) in table {
            let mut own = crate::backend(c).unwrap();
            own.set_join_live(true);
            assert_eq!(own.join_live(), want, "{c:?} through its backend");
            let mut mirror = crate::open_mirror(c, "HDMI-A-1").unwrap();
            mirror.set_join_live(true);
            assert!(!mirror.join_live(), "mirror of {c:?} through its backend");
        }
    }

    /// What a config reload does to the heads each compositor's `exclusive` session switched
    /// off. Only Hyprland, niri and wlroots watch for one.
    #[test]
    fn each_compositor_says_what_a_reload_does_to_its_darkened_heads() {
        use Compositor::*;
        use Reload::*;
        let table = [
            (Kwin, Nothing),
            (Gamescope, Nothing),
            (Mutter, Nothing),
            (Wlroots, Reapplied),
            (Hyprland, Reapplied),
            (Niri, Reapplied),
            (Umbriel, Relights),
            (Mango, Relights),
            (Aqueous, Relights),
        ];
        assert_eq!(table.map(|(c, _)| c).to_vec(), Compositor::all());
        for (c, want) in table.into_iter().chain([(Windows, Nothing)]) {
            assert_eq!(c.reload(), want, "{c:?}");
            assert_eq!(DisplayKind::Own(c).reload(), want, "{c:?}");
            assert_eq!(DisplayKind::Mirror(c).reload(), Nothing, "mirror of {c:?}");
        }
        assert_eq!(
            table.iter().filter(|(_, r)| r.relights_unwatched()).count(),
            3
        );
    }

    /// The last-resort desktop sniff, as `detect` calls it: on the uppercased desktop name.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_sniff_reads_each_desktop_name() {
        use Compositor::*;
        let rows: &[(&str, Option<Compositor>)] = &[
            ("KDE", Some(Kwin)),
            ("GNOME", Some(Mutter)),
            ("ubuntu:GNOME", Some(Mutter)),
            // wanted: niri is read before GNOME, as a niri session may say both
            ("niri:GNOME", Some(Niri)),
            // wanted: Cinnamon has no virtual-output API and is refused ahead of GNOME
            ("X-Cinnamon", None),
            ("X-Cinnamon:GNOME-Flashback", None),
            ("sway", Some(Wlroots)),
            ("scroll", Some(Wlroots)),
            ("Hyprland", Some(Hyprland)),
            ("niri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            ("Aqueous", Some(Aqueous)),
            ("Pearl:Aqueous", Some(Aqueous)),
            // accident: detection stores `gamescope` for a Game Mode session and no arm reads it
            ("gamescope", None),
            ("XFCE", None),
            ("kde", Some(Kwin)),
            // The sniff reads names in a fixed order: Cinnamon, niri, Umbriel, mango, Aqueous, KDE,
            // GNOME, Hyprland, then the wlroots set. A desktop that names two takes the one it reads
            // first, wherever that one stands in the name.
            ("X-Cinnamon:niri", None),
            ("niri:X-Cinnamon", None),
            ("niri:umbriel", Some(Niri)),
            ("umbriel:niri", Some(Niri)),
            ("umbriel:mango", Some(Umbriel)),
            ("mango:umbriel", Some(Umbriel)),
            ("mango:KDE", Some(Mango)),
            ("KDE:mango", Some(Mango)),
            ("mango:Aqueous", Some(Mango)),
            ("KDE:Aqueous", Some(Aqueous)),
            ("KDE:GNOME", Some(Kwin)),
            ("GNOME:KDE", Some(Kwin)),
            ("GNOME:Hyprland", Some(Mutter)),
            ("Hyprland:GNOME", Some(Mutter)),
            ("Hyprland:sway", Some(Hyprland)),
            ("sway:Hyprland", Some(Hyprland)),
            ("GNOME:niri", Some(Niri)),
            ("wlroots", Some(Wlroots)),
        ];
        for (desktop, want) in rows {
            let got = compositor_from_xdg(&desktop.to_ascii_uppercase()).ok();
            assert_eq!(got, *want, "{desktop:?}");
        }
    }

    /// Every spelling a pin is read for. Every reader of a pin takes every one of them.
    #[test]
    fn a_pin_answers_every_spelling_as_it_does_today() {
        use Compositor::*;
        let rows: &[(&str, Option<Compositor>)] = &[
            ("kwin", Some(Kwin)),
            ("kde", Some(Kwin)),
            ("plasma", Some(Kwin)),
            ("mutter", Some(Mutter)),
            ("gnome", Some(Mutter)),
            ("wlroots", Some(Wlroots)),
            ("sway", Some(Wlroots)),
            ("wlr", Some(Wlroots)),
            ("river", Some(Wlroots)),
            ("hyprland", Some(Hyprland)),
            ("hypr", Some(Hyprland)),
            ("niri", Some(Niri)),
            ("biri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            ("mangowm", Some(Mango)),
            ("mangowc", Some(Mango)),
            ("gamescope", Some(Gamescope)),
            // wanted: these four are wire values; a pin names a backend or nothing
            ("auto", None),
            ("detect", None),
            ("default", None),
            ("windows", None),
            ("KWin", Some(Kwin)),
            (" kwin ", Some(Kwin)),
            ("nope", None),
        ];
        for (spelling, want) in rows {
            assert_eq!(Compositor::from_pin(spelling), *want, "{spelling:?}");
        }
    }

    /// The error for a pin that names no backend lists each backend once, by its own name.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_pin_error_lists_each_backend_by_one_name() {
        let message = unknown_pin_error("nope").to_string();
        let list = message
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .expect("the message ends in a parenthesised list");
        let want = [
            "kwin",
            "gamescope",
            "mutter",
            "wlroots",
            "hyprland",
            "niri",
            "umbriel",
            "mango",
            "aqueous",
        ];
        assert_eq!(list.split('|').collect::<Vec<_>>(), want);
        for name in want {
            assert!(Compositor::from_pin(name).is_some(), "{name}");
        }
    }

    /// Every row has an id, a display name and a wire byte of its own, and its wire value names
    /// the same row again. No process name or desktop name is in two rows, and the desktop
    /// sniff reads each row that has a desktop name, once.
    #[test]
    fn every_row() {
        use std::collections::HashSet;
        let rows: Vec<Compositor> = CompositorPref::ALL
            .iter()
            .filter_map(|&p| Compositor::from_pref(p))
            .collect();
        let (mut ids, mut names, mut bytes) = (HashSet::new(), HashSet::new(), HashSet::new());
        let (mut comms, mut desktops) = (HashSet::new(), HashSet::new());
        for &c in &rows {
            let pref = c.as_pref();
            assert!(ids.insert(c.id()), "{c:?} id");
            assert!(
                names.insert(DisplayKind::Own(c).name()),
                "{c:?} display name"
            );
            assert!(bytes.insert(pref.to_u8()), "{c:?} wire byte");
            assert_eq!(CompositorPref::from_u8(pref.to_u8()), pref, "{c:?}");
            assert_eq!(CompositorPref::from_name(c.id()), Some(pref), "{c:?}");
            assert_eq!(Compositor::from_pref(pref), Some(c), "{c:?}");
            for &comm in c.comm() {
                assert!(comms.insert(comm), "{comm} in two rows");
            }
            for &desktop in c.facts().xdg {
                assert!(desktops.insert(desktop), "{desktop} in two rows");
            }
            let sniffed = SNIFF_ORDER.iter().filter(|&&s| s == c).count();
            assert_eq!(
                sniffed,
                usize::from(!c.facts().xdg.is_empty()),
                "{c:?} sniff"
            );
        }
        assert!(!names.contains(DisplayKind::Mirror(Compositor::Kwin).name()));
    }
}
