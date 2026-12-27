//! A screen that is a state, its `step` and a component, as the shell has it.
//!
//! [`Hosted`] answers [`ScreenView`] for every such screen. Before each input and each frame it
//! reads what the view shows ([`Drawn::props`]), and the component runs again only where that is no
//! longer what it was. What comes of an input or a frame goes to `step`, and where a step sends
//! focus ([`Outbox::focus`]) it goes once that input's messages are dealt with.

use super::prelude::Element;
use super::{Host, SharedTree};
use crate::glyphs::Hint;
use crate::pointer::{Pointer, PointerKind};
use crate::render::{Fire, ScopeKey, Tree};
use crate::screens::{Ctx, EditField, Focus, Outbox, Raw, ScreenState, ScreenView};
use crate::theme::Fonts;
use crate::widgets::Tag;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
#[cfg(test)]
use skia_safe::Canvas;
use skia_safe::Rect;
use std::borrow::Cow;
use std::cell::{Ref, RefMut};
use std::ops::Deref;

/// How a [`ScreenState`] looks: its component, and what that shows.
pub(crate) trait Drawn: ScreenState {
    /// What the component is rendered from: values, so that two of them compare.
    type Props: Clone + PartialEq + 'static;

    const COMPONENT: fn(Self::Props) -> Element;

    /// What the view shows now. A change in the console's data, as of a host or a setting, reaches
    /// the component here and in no other way.
    fn props(&self, ctx: &Ctx) -> Self::Props;

    /// The view showed `was` and is to show `now`: the message for a state that has to follow. So a
    /// state keeps no copy of the console's data to compare with.
    fn on_change(&self, _was: &Self::Props, _now: &Self::Props) -> Option<Self::Msg> {
        None
    }

    /// A frame at scale `k` is about to be drawn, and `tree` is as the last one left it: the message
    /// for a state in which something goes on by itself, as covers that decode.
    fn on_frame(&self, _k: f64, _tree: &Tree) -> Option<Self::Msg> {
        None
    }
}

pub(crate) struct Hosted<S: Drawn> {
    state: S,
    host: Host<S::Props>,
    /// What frames asked of the shell since it last took that ([`ScreenView::asked`]).
    asked: Outbox,
}

/// The state, to read. Only a message changes it.
impl<S: Drawn> Deref for Hosted<S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.state
    }
}

impl<S: Drawn> Hosted<S> {
    pub(crate) fn of(state: S) -> Hosted<S> {
        Hosted {
            state,
            host: Host::new(S::COMPONENT),
            asked: Outbox::default(),
        }
    }

    /// Has the state take `msg`, which no component sent.
    pub(crate) fn tell(
        &mut self,
        msg: S::Msg,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let pulse = self.state.step(msg, ctx, fx);
        self.follow(ctx, fx);
        pulse
    }

    /// Takes focus to where a step sent it ([`Outbox::focus`]).
    pub(crate) fn follow(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        while let Some(to) = fx.focus.take() {
            let Hosted { state, host, .. } = self;
            // Before the tree changes: it goes by where the last frame drew them.
            let near = match &to {
                Focus::Nearest { of, .. } => host.tree().across(of),
                _ => None,
            };
            host.show(state.props(ctx));
            let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
            match to {
                Focus::Nearest { or, .. } => drop(host.focus(&near.unwrap_or(or), fx, step)),
                Focus::Refused(dir) => host.tree().refuse(dir),
                Focus::On(id) => drop(host.focus(&id, fx, step)),
            }
        }
    }

    /// What the view shows from here on, once the state has followed what changed.
    fn now(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> S::Props {
        let now = self.state.props(ctx);
        let msg = match &*self.host.shown() {
            Some(was) if *was != now => self.state.on_change(was, &now),
            _ => None,
        };
        let Some(msg) = msg else {
            return now;
        };
        self.tell(msg, ctx, fx);
        self.state.props(ctx)
    }

    /// The state, for what comes from outside of the screen's own input: the shell sends focus into
    /// it, or it holds a screen that takes its own input and frame. All else changes by a message.
    pub(crate) fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    /// How far the shell's trays are to reach in over the screen, px ([`Tree::trays`]).
    pub(crate) fn trays(&self) -> (f32, f32) {
        self.host.trays()
    }

    /// The screen on its own, in one go.
    #[cfg(test)]
    pub(crate) fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        self.lay(rect, k, dt, fonts, ctx);
        self.tree().paint(canvas, ctx.ui, fonts, k, dt);
        self.rested(ctx);
    }

    /// Draws what stands over the shell's trays, over [`Self::render`].
    #[cfg(test)]
    pub(crate) fn render_over(
        &mut self,
        canvas: &Canvas,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &Ctx,
    ) {
        self.tree().draw_over(canvas, ctx.ui, fonts, k, dt);
    }

    /// The tree, for where something in it stands.
    pub(crate) fn tree(&mut self) -> RefMut<'_, Tree> {
        self.host.tree()
    }

    /// [`Self::tree`], for one who changes nothing.
    pub(crate) fn peek(&self) -> Ref<'_, Tree> {
        self.host.peek()
    }
}

impl<S: Drawn> ScreenView for Hosted<S> {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (props, state) = (self.now(ctx, fx), &mut self.state);
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        let pulse = self.host.menu(props, ev, fx, step);
        self.catch_up(ctx, fx);
        pulse
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let (props, state) = (self.now(ctx, fx), &mut self.state);
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        let taken = self.host.pointer(props, p, fx, step);
        self.catch_up(ctx, fx);
        taken
    }

    fn raw(&mut self, input: Raw, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let (props, state) = (self.now(ctx, fx), &mut self.state);
        let act = |tree: &mut Tree, fire: Fire| match input {
            Raw::Finger(p) if p.kind == PointerKind::LongPress => tree.pointer(p, fire),
            Raw::Finger(p) => tree.pan(p, fire),
            Raw::Text(typed) => tree.text(typed, fire),
            Raw::Key(key) => tree.key(key, fire),
            Raw::Preedit(text) => tree.preedit(text, fire),
        };
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        let taken = self.host.act(props, act, fx, step);
        self.catch_up(ctx, fx);
        taken
    }

    /// An input ends with it too: a second one can come before the next frame, and by then the
    /// shell asks whether a field is open, what has focus and what the hints are.
    fn catch_up(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        self.follow(ctx, fx);
        let now = self.now(ctx, fx);
        self.host.show(now);
        let state = &mut self.state;
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        if self.host.land_early(fx, step) {
            self.follow(ctx, fx);
            let now = self.now(ctx, fx);
            self.host.show(now);
        }
    }

    fn join(&mut self, tree: &SharedTree) {
        self.host.join(tree);
    }

    fn scope(&self) -> ScopeKey {
        self.host.scope()
    }

    /// The console's clock is that of every tree. A frame can move focus, and what a step asks the
    /// shell for then is kept until the shell takes it ([`ScreenView::asked`]).
    fn lay(&mut self, rect: Rect, k: f64, dt: f64, fonts: &Fonts, ctx: &mut Ctx) {
        let (ui, mut asked) = (ctx.ui, std::mem::take(&mut self.asked));
        let fx = &mut asked;
        self.tree().clock(ctx.t);
        let msg = self.state.on_frame(k, &self.host.peek());
        if let Some(msg) = msg {
            self.tell(msg, ctx, fx);
        }
        let props = self.now(ctx, fx);
        let step = |s: &mut Self, msg| {
            s.tell(msg, ctx, fx);
            s.state.props(ctx)
        };
        Host::lay(self, |s| &mut s.host, props, ui, fonts, rect, k, dt, step);
        self.asked = asked;
    }

    fn rested(&mut self, ctx: &mut Ctx) {
        let mut asked = std::mem::take(&mut self.asked);
        for msg in self.host.rested(ctx.ui) {
            self.tell(msg, ctx, &mut asked);
        }
        self.asked = asked;
    }

    fn asked(&mut self) -> &mut Outbox {
        &mut self.asked
    }

    fn moves(&self) -> bool {
        self.host.restless()
    }

    fn press(&mut self) {
        self.tree().press();
    }

    fn edit_field(&self) -> Option<EditField> {
        self.host.field(|field| EditField {
            label: field.input.label.clone(),
            text: field.input.text.clone().unwrap_or_default(),
            digits: field.input.digits,
            secure: field.input.text.is_none(),
        })
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let label = || self.host.spoken();
        self.state.announcement(ctx).or_else(label)
    }

    fn title(&self) -> String {
        self.state.title()
    }

    fn title_tag(&self, ctx: &Ctx) -> Option<Tag> {
        self.state.title_tag(ctx)
    }

    fn title_line(&self, ctx: &Ctx) -> Option<String> {
        self.state.title_line(ctx)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        self.state.hints(ctx)
    }

    fn names_every_key(&self) -> bool {
        self.state.names_every_key()
    }

    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>> {
        self.state.foot(ctx)
    }
}
