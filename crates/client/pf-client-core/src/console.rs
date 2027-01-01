//! Overlay actions, pointer input, and session-phase notifications shared by the
//! Vulkan presenter and the Android GL host. Lives here, not in `pf-console-ui`:
//! that crate sits above `pf-presenter` and would cycle.

/// Pairing, discovery, and library fetches ride the console command bus,
/// not this enum.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum OverlayAction {
    /// `launch` is a library title id on Hello (`None` = desktop);
    /// `title` is display-only.
    Launch {
        addr: String,
        port: u16,
        fp_hex: String,
        launch: Option<String>,
        title: String,
        /// A dangling id falls back through `trust::effective_settings`;
        /// it never blocks the connect.
        preset: Option<String>,
        /// The profile id to play as; `None` names none and the host picks.
        #[serde(default)]
        profile: Option<String>,
        /// The player said yes to "Play on this device instead?": every dial of this connect
        /// takes the profile over.
        #[serde(default)]
        take_over: bool,
    },
    /// Browse continues. A dial that already won is quit-closed.
    CancelConnect,
    /// The launch hold is done — the game is up, or the player asked to see.
    ///
    /// For a host that draws this console OVER its stream (the Vulkan session) the reveal is
    /// internal and this says nothing new. It exists for a host that must SWAP to a stream
    /// view of its own: Android leaves the console for its stream screen, and doing that at
    /// the handshake would put a second launch screen in front of the first. The session is
    /// held from the dial landing until this arrives.
    ShowStream,
    Quit,
    /// SDL owns the clipboard and lives on the run-loop thread, so this
    /// cannot ride the console command bus.
    CopyText(String),
    /// Pin a home-screen shortcut that opens `url`, labelled `title`. Android only.
    PinShortcut {
        url: String,
        title: String,
    },
    /// Save `url` as a launcher file a frontend opens, named after `title`. Android only.
    SaveLauncherFile {
        url: String,
        title: String,
    },
    /// Save a launcher file for each title of the host `url` links to, into a folder the
    /// user picks. Android only.
    SaveLauncherFiles {
        url: String,
    },
}

/// A touchscreen contact is always `Primary`; Back lives on glass, not a
/// second finger-button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Primary,
    /// The console treats this as Back.
    Secondary,
}

/// Pointer or touch in swapchain pixels, not window coordinates. Hit-testing
/// uses last-frame overlay rects; the run loop (window owner) converts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerInput {
    Move {
        x: f32,
        y: f32,
    },
    Down {
        x: f32,
        y: f32,
        button: PointerButton,
        /// Touch waits for lift so a swipe can scroll; mouse acts on press.
        /// Only `Down` carries the flag — the console tracks the gesture.
        touch: bool,
    },
    Up {
        x: f32,
        y: f32,
        button: PointerButton,
    },
    /// `dy` > 0 scrolls away from the user.
    Wheel {
        x: f32,
        y: f32,
        dy: f32,
    },
    /// Drop any armed press without acting.
    Cancel,
}

/// Browse-mode lifecycle. OSD/HUD ignore these.
pub enum SessionPhase<'a> {
    Connecting,
    /// The host is asking its operator about this device; the connect waits on that. Its text
    /// is the code the operator sees, empty from an embedder that gives the console the code
    /// itself.
    AwaitingApproval(&'a str),
    Streaming,
    /// The session is gone, as core reads a session's end: browse returns to the library and
    /// routes it as [`crate::connect::exit_route`] says.
    Ended(crate::connect::ConnectOutcome),
    /// Auto-redial after the negotiated codec ran out of decode rungs. Distinct from
    /// [`Self::Ended`]: that invites a manual reconnect that is already in flight.
    Reconnecting(&'a str),
    /// The host did not start the game this session launched, and said this: a launch hold
    /// ends with it.
    LaunchRefused(&'a str),
}
