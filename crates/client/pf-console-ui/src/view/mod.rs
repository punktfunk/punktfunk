//! Where a screen's component meets the console: a [`Host`] holds one component and the tree
//! it is drawn in, and hands them what the shell hands a screen.
//!
//! A screen calls [`Host::menu`], [`Host::pointer`] and [`Host::frame`] from its own
//! [`ScreenView`](crate::screens::ScreenView) with the props its component has now. A
//! component changes nothing: its handlers [`prelude::send`] a message, and once the tree is
//! done with the input the host gives each message to the screen's `step`. A frame answers with
//! its own.

mod dx;
pub(crate) mod prelude;
mod row;
#[cfg(test)]
mod tests;

pub(crate) use dx::Host;

use crate::pointer::Pointer;
use crate::render::Tree;
use crate::screens::Outbox;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};

impl<P: Clone + PartialEq + 'static> Host<P> {
    /// A menu event for the view of `props`. The pulse is the last message's, or what the tree
    /// answered when nobody sent one. A Back that nobody takes leaves the screen.
    pub(crate) fn menu<M: 'static>(
        &mut self,
        props: P,
        ev: MenuEvent,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> Option<MenuPulse> {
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

    /// The mouse or a tap on the view of `props`. `true` when it was for something there.
    pub(crate) fn pointer<M: 'static>(
        &mut self,
        props: P,
        p: Pointer,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.show(props);
        self.land(fx, &mut step);
        let (taken, sent) = self.input(|tree, fire| tree.pointer(p, fire));
        for msg in sent {
            step(msg, fx);
        }
        taken
    }

    /// Takes focus to the node called `id`, as a step asked. `false` when there is none, or it
    /// takes no focus. The input that led here has its pulse, so what comes of this has none.
    #[cfg_attr(not(test), allow(dead_code))] // A screen asks for it where it needs it.
    pub(crate) fn focus<M: 'static>(
        &mut self,
        id: &str,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        let (found, sent) = self.input(|tree, fire| tree.focus_on(id, fire));
        for msg in sent {
            step(msg, fx);
        }
        found
    }

    /// Lets focus land on a target before an input asks for one. What comes of it is no answer
    /// to the input, so its pulse is dropped.
    fn land<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) {
        for msg in self.input(Tree::reseat).1 {
            step(msg, fx);
        }
    }
}
