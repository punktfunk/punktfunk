//! A screen the host opens for a client: the mode it asks for, the glass the client shows the
//! picture on, and whose screen it is.
//!
//! The registry builds one at acquire ([`Screen::resolve`]) and hands it to the backend it
//! calls: `create`, and a kept display's `resize_kept` or `rejoin_kept`. A backend reads the
//! mode from it, and the glass where it passes a size on: gamescope to Steam, Windows and macOS
//! into the display they declare.

use crate::{DisplayKind, Mode};

/// What a client says of the glass a picture is on, in millimetres, width then height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Glass {
    /// The size the picture has on the glass. `None` is unknown.
    pub picture: Option<(u16, u16)>,
    /// The size of the whole monitor the picture is on, larger than the picture's for a
    /// window. `None` takes the picture for it.
    pub monitor: Option<(u16, u16)>,
}

/// One screen a backend makes or hands on, as the registry asked for it.
#[derive(Clone, Debug)]
pub struct Screen {
    mode: Mode,
    glass: Glass,
}

impl Screen {
    /// The screen `who` asks of a `kind` display at `mode`, on `glass`. `who` is a device's
    /// identity, or a further screen's own.
    pub(crate) fn resolve(
        _kind: DisplayKind,
        mode: Mode,
        _who: Option<[u8; 32]>,
        glass: Glass,
    ) -> Screen {
        Screen { mode, glass }
    }

    /// A screen of nobody's at `mode`, with no glass: for a probe, a test or an experiment
    /// that opens a display outside the registry.
    pub fn without_client(kind: DisplayKind, mode: Mode) -> Screen {
        Screen::resolve(kind, mode, None, Glass::default())
    }

    /// The mode asked for.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The glass the client shows the picture on.
    pub fn glass(&self) -> Glass {
        self.glass
    }
}
