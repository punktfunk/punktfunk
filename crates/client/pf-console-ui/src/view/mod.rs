//! Where a screen's component meets the console: a [`Host`] holds one component and the tree
//! it is drawn in, and hands them what the shell hands a screen.
//!
//! A screen calls [`Host::menu`], [`Host::pointer`] and [`Host::frame`] from its own
//! [`ScreenView`](crate::screens::ScreenView) with the props its component has now. A
//! component changes nothing: its handlers [`prelude::send`] a message, and once the tree is
//! done with the input the host gives each message to the screen's `step`.

mod dx;
pub(crate) mod prelude;
mod row;
#[cfg(test)]
mod tests;

pub(crate) use dx::Host;

use crate::pointer::Pointer;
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
        let (taken, sent) = self.input(|tree, fire| tree.pointer(p, fire));
        for msg in sent {
            step(msg, fx);
        }
        taken
    }
}
