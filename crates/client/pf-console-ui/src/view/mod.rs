//! Where a screen's component meets the console.
//!
//! A screen is a state with its `step` ([`ScreenState`](crate::screens::ScreenState)) and a
//! component ([`Drawn`]), and [`Hosted`] is both to the shell. A component changes nothing: its
//! handlers [`prelude::send`] a message, and once the tree is done with an input each message goes
//! to `step`. A frame has messages of its own, and they are taken before it paints.
//!
//! [`Host`] is under that: one component and the tree it is drawn in, for what is drawn from a
//! component and is no screen, as the panel of stats over a stream. [`kit`] is what the screens'
//! components are made of.

pub(crate) mod curve;
mod dx;
mod hosted;
pub(crate) mod kit;
pub(crate) mod prelude;
pub(crate) mod shell;
#[cfg(test)]
mod tests;

pub(crate) use dx::{Host, SharedTree};
pub(crate) use hosted::{Drawn, Hosted};

use crate::pointer::Pointer;
use crate::render::{Fire, Tree};
use crate::screens::Outbox;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};

impl<P: Clone + PartialEq + 'static> Host<P> {
    /// A menu event for the view of `props`. The pulse is the last message's, or what the tree
    /// answered when nobody sent one. A Back that nobody takes leaves the screen, and a view that
    /// leaves already takes nothing.
    pub(crate) fn menu<M: 'static>(
        &mut self,
        props: P,
        ev: MenuEvent,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> Option<MenuPulse> {
        if self.tree().deaf() {
            return None;
        }
        self.show(props);
        self.land(fx, &mut step);
        let (mut pulse, sent) = self.input(|tree, fire| tree.menu(ev, fire));
        if ev == MenuEvent::Back && sent.is_empty() {
            fx.pop();
        }
        for msg in sent {
            pulse = step(msg, fx);
        }
        pulse
    }

    /// The mouse or a tap on the view of `props`. `true` when it was for something there. The pulse
    /// goes to [`Outbox::cue`], as [`Self::menu`] has it. A tap can move focus as well as act, and
    /// then the act has the say.
    pub(crate) fn pointer<M: 'static>(
        &mut self,
        props: P,
        p: Pointer,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.show(props);
        self.land(fx, &mut step);
        let ((taken, mut pulse), sent) = self.input(|tree, fire| tree.point(p, fire));
        if !sent.is_empty() {
            pulse = None;
        }
        for msg in sent {
            let next = step(msg, fx);
            if matches!(pulse, None | Some(MenuPulse::Move)) {
                pulse = next.or(pulse);
            }
        }
        fx.cue = pulse;
        taken
    }

    /// Any other input, which the view of `props` gets through `act`. Answers with what that does.
    pub(crate) fn act<T, M: 'static>(
        &mut self,
        props: P,
        act: impl FnOnce(&mut Tree, Fire) -> T,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> T {
        self.show(props);
        self.land(fx, &mut step);
        self.give(act, fx, &mut step)
    }

    /// Takes focus to the node called `id`, as a step asked. `false` when there is none, or it
    /// takes no focus. The input that led here has its pulse, so what comes of this has none.
    pub(crate) fn focus<M: 'static>(
        &mut self,
        id: &str,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.give(|tree, fire| tree.focus_on(id, fire), fx, &mut step)
    }

    /// Lets focus land on a target before an input asks for one. What comes of it is no answer
    /// to the input, so its pulse is dropped.
    fn land<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) {
        self.give(Tree::reseat, fx, step);
    }

    /// Lets focus land at the end of an input ([`Tree::reseat_early`]). `true` when it moved.
    fn land_early<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.give(Tree::reseat_early, fx, &mut step)
    }

    /// Hands the tree something through `act`, and `step` each message that comes of it.
    fn give<T, M: 'static>(
        &mut self,
        act: impl FnOnce(&mut Tree, Fire) -> T,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> T {
        let (did, sent) = self.input(act);
        for msg in sent {
            step(msg, fx);
        }
        did
    }
}
