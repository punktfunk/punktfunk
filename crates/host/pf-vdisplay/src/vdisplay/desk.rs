//! The picture of the desktop session a flat game runs in, while a VR session streams beside it.
//!
//! Two sources, and nothing is created for either: the running gamescope that Steam starts its
//! games in, and the display the host keeps for SteamVR on a desktop without a monitor. The
//! gamescope keeps its mode and its input. The VR host owns the kept display: once it lets go, the
//! display goes with the last picture taken from it here, with no linger.

use crate::backend::{DisplayOwnership, VirtualDisplay, VirtualOutput};
use crate::{gamescope, mirror, registry, Compositor, DisplayKind, PortalCursorMode, Screen};
use anyhow::{Context, Result};

#[derive(Debug)]
enum Source {
    Gamescope(gamescope::SteamSession),
    /// The display of this generation in the registry, on this compositor.
    Kept(Compositor, u64),
}

struct DeskDisplay {
    source: Source,
    last_cursor_mode: Option<PortalCursorMode>,
}

/// The desk's picture as a display that a pipeline builds on, or `None` while there is none to
/// take. `kept`: the compositor and the [`VirtualOutput::pool_gen`] of the display kept for SteamVR.
pub fn open_desk(kept: Option<(Compositor, u64)>) -> Option<Box<dyn VirtualDisplay>> {
    let running = gamescope::steam_session().map(Source::Gamescope);
    let source = running.or_else(|| kept.map(|(c, generation)| Source::Kept(c, generation)))?;
    Some(Box::new(DeskDisplay {
        source,
        last_cursor_mode: None,
    }))
}

impl VirtualDisplay for DeskDisplay {
    /// The running gamescope as a session attaches to it: a mirrored gamescope head is captured
    /// under no gamescope rule, and its reliable node needs them.
    fn kind(&self) -> DisplayKind {
        match self.source {
            Source::Gamescope(_) => DisplayKind::Own(Compositor::Gamescope),
            Source::Kept(compositor, _) => DisplayKind::Mirror(compositor),
        }
    }

    fn gives_way(&self) -> bool {
        true
    }

    fn last_portal_cursor_mode(&self) -> Option<PortalCursorMode> {
        self.last_cursor_mode
    }

    fn ownership(&self) -> DisplayOwnership {
        DisplayOwnership::External
    }

    /// Finds the source anew on each call, so a build after a lost capture takes the node of a
    /// gamescope that restarted.
    fn create(&mut self, screen: &Screen) -> Result<VirtualOutput> {
        match self.source {
            Source::Gamescope(session) => session.output(screen.mode()),
            Source::Kept(compositor, generation) => {
                let (out, name) = registry::hold(generation)
                    .context("take the display kept for steamvr: it is gone")?;
                let cast = mirror::cast_output(compositor, &name, false)?;
                self.last_cursor_mode = cast.cursor_mode;
                let mut out = registry::with_cast(out, cast.into_cast());
                // The owner's to place, resize and retire: no generation goes with the output.
                (out.reused_gen, out.pool_gen) = (None, None);
                out.ownership = DisplayOwnership::External;
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the source, the output is no display of the host's own, and its capture gives way.
    /// The gamescope's node is captured as a gamescope's.
    #[test]
    fn a_desks_picture_is_captured_by_its_compositors_rules() {
        let steam = gamescope::SteamSession::of_the_box();
        for (source, kind) in [
            (
                Source::Gamescope(steam),
                DisplayKind::Own(Compositor::Gamescope),
            ),
            (
                Source::Kept(Compositor::Kwin, 1),
                DisplayKind::Mirror(Compositor::Kwin),
            ),
        ] {
            let desk = DeskDisplay {
                source,
                last_cursor_mode: None,
            };
            assert_eq!(desk.kind(), kind);
            assert_eq!(desk.ownership(), DisplayOwnership::External);
            assert!(desk.gives_way());
        }
    }
}
