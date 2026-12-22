//! What a stream decides again when its host changes compositor, for example from Game Mode to
//! a desktop: [`CapsSeen`] notices the change, [`MouseModel`] keeps the player's pick apart from
//! the model that runs. Pure: `Shell::caps_tick` reads the host and performs.

use punktfunk_core::config::CompositorPref;

/// The host's answer as this stream last read it.
pub(crate) struct CapsSeen {
    /// `NativeClient::caps_seq` at that reading.
    seq: u32,
    compositor: CompositorPref,
}

impl CapsSeen {
    pub(crate) fn new(seq: u32, compositor: CompositorPref) -> CapsSeen {
        CapsSeen { seq, compositor }
    }

    /// `None` while `seq` stands. Once it moved: whether the compositor changed with it. `seq`
    /// is read before `compositor` runs, so a change in between shows on the next pass.
    pub(crate) fn step(
        &mut self,
        seq: u32,
        compositor: impl FnOnce() -> CompositorPref,
    ) -> Option<bool> {
        if std::mem::replace(&mut self.seq, seq) == seq {
            return None;
        }
        let now = compositor();
        Some(std::mem::replace(&mut self.compositor, now) != now)
    }
}

/// The mouse model the player picked and the one that runs; `true` is Desktop, `false`
/// Capture. In Game Mode the mouse stays captured whatever the player picked (`pinned`); on a
/// desktop the pick runs, until an app there takes the pointer ([`Self::hint`]).
pub(crate) struct MouseModel {
    picked: bool,
    pinned: bool,
    desktop: bool,
}

impl MouseModel {
    pub(crate) fn new(picked: bool, pinned: bool) -> MouseModel {
        MouseModel {
            picked,
            pinned,
            desktop: picked && !pinned,
        }
    }

    pub(crate) fn desktop(&self) -> bool {
        self.desktop
    }

    pub(crate) fn picked(&self) -> bool {
        self.picked
    }

    pub(crate) fn pinned(&self) -> bool {
        self.pinned
    }

    /// The player flips the running model, and that is their pick for the rest of the session.
    /// `None` while pinned, which leaves the pick alone.
    pub(crate) fn toggle(&mut self) -> Option<bool> {
        if self.pinned {
            return None;
        }
        self.desktop = !self.desktop;
        self.picked = self.desktop;
        Some(self.desktop)
    }

    /// The host's relative hint asks for `desktop`. It speaks for the app that holds the
    /// pointer now, so the player's pick stands. `true` when the running model flipped.
    pub(crate) fn hint(&mut self, desktop: bool) -> bool {
        let flips = !self.pinned && self.desktop != desktop;
        if flips {
            self.desktop = desktop;
        }
        flips
    }

    /// The host runs on another compositor, `pinned` in Game Mode: the pick runs again unless
    /// pinned. An app's hint ended with its compositor. `true` when the running model flipped.
    pub(crate) fn switched(&mut self, pinned: bool) -> bool {
        let was = self.desktop;
        *self = MouseModel::new(self.picked, pinned);
        self.desktop != was
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CompositorPref::{Gamescope, Kwin};

    #[test]
    fn a_change_is_seen_once_and_names_a_new_compositor() {
        let mut seen = CapsSeen::new(0, Gamescope);
        assert_eq!(seen.step(0, || unreachable!("nothing moved")), None);
        assert_eq!(seen.step(1, || Kwin), Some(true));
        assert_eq!(seen.step(1, || Kwin), None, "once per change");
        assert_eq!(seen.step(2, || Kwin), Some(false), "the same compositor");
        assert_eq!(seen.step(3, || Gamescope), Some(true));
    }

    #[test]
    fn the_players_pick_runs_on_every_desktop_and_never_in_game_mode() {
        let mut m = MouseModel::new(true, true);
        assert!(!m.desktop(), "connected in Game Mode");
        for round in 0..2 {
            assert!(m.switched(false), "round {round}: to the desktop");
            assert!(m.desktop());
            assert!(m.switched(true), "round {round}: to Game Mode");
            assert!(!m.desktop());
        }
    }

    #[test]
    fn a_toggle_to_capture_outlives_game_mode() {
        let mut m = MouseModel::new(true, false);
        assert_eq!(m.toggle(), Some(false));
        assert!(!m.switched(true) && !m.desktop());
        assert!(!m.switched(false) && !m.desktop());
        assert_eq!(m.toggle(), Some(true));
        m.switched(true);
        assert!(m.switched(false) && m.desktop());
    }

    #[test]
    fn a_toggle_in_game_mode_is_refused_and_keeps_the_pick() {
        for picked in [false, true] {
            let mut m = MouseModel::new(picked, true);
            assert_eq!(m.toggle(), None);
            assert!(!m.desktop());
            m.switched(false);
            assert_eq!(m.desktop(), picked);
        }
    }

    /// A game that held the pointer at the switch does not decide the next desktop's model.
    #[test]
    fn a_hint_flips_the_running_model_and_never_the_pick() {
        let mut m = MouseModel::new(true, false);
        assert!(m.hint(false) && !m.desktop());
        assert!(!m.hint(false), "already there");
        assert!(!m.switched(true));
        assert!(!m.hint(true), "pinned");
        assert!(m.switched(false) && m.desktop());
        assert!(m.hint(false));
        assert!(m.switched(false), "another desktop");
        assert!(m.desktop());
    }
}
