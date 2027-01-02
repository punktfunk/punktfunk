//! In-stream quick-action ring (`design/touch-client-overlay.md`).
//!
//! Six slots plus a centre "More" that opens the stream's menu. A twist (`RingInput::Turn`)
//! drives the opening; an `Action::Ring` shortcut (`RingInput::Toggle`) opens it at the
//! window centre. A slot shows its icon, a pad type its pad mark, a shortcut its keycap
//! chord; a slot with none of these shows a short text label.
//!
//! [`state`] holds what the ring is doing and [`view`] is what it looks like. [`Ring`] is both to a
//! host.
//!
//! The keyboard row over a stream runs the same quick actions with the ring closed
//! ([`Ring::fire`]).
//!
//! Contract: nothing is drawn while closed; every pointer event but a pan or long-press
//! offer is consumed while open (the scrim). Commands leave via [`Ring::take_command`];
//! host actions via [`Ring::take_cmds`].

mod spec;
mod state;
#[cfg(test)]
pub(crate) mod tests;
mod view;

use crate::art::Pic;
use crate::glyphs::GlyphStyle;
use crate::input::Key;
use crate::model::ConsoleCmd;
use crate::pointer::{Pointer, PointerKind};
use crate::screens::map::Plays;
use crate::screens::Outbox;
use crate::theme::{Fonts, Frame};
use crate::view::kit::Place;
use crate::view::Host;
use crate::widgets::{Does, Key as Cap, RowButton};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{key_legend, key_vk, RowSlot, SlotId};
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use skia_safe::{Canvas, IRect, Rect};
pub(crate) use spec::Slots;
use state::{Item, Msg, Stage, State, Tab, CENTRE};
use std::cell::Ref;
use std::time::Instant;
pub(crate) use view::{opens, Dial, Discs, Edit, LABEL_H};

/// The ring of quick actions over a stream. A host feeds it pad or key events and facts, draws it over
/// the stream once per frame, and drains its commands; it never touches the session itself.
pub struct Ring {
    state: State,
    host: Host<view::ViewProps>,
    /// What plays here, where the host knows more of it than the facts say, and its picture.
    plays: Option<Plays>,
    picture: Option<Pic>,
    /// Of the last frame: the window's size, px, its scale, and whether motion is reduced. Then how
    /// the keys at the foot of the menu are drawn.
    room: ((f32, f32), f32, bool),
    glyphs: GlyphStyle,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub(crate) fn new() -> Ring {
        let mut host = Host::new(view::View);
        // Nothing around the ring has a focus plate that its menu's could come from.
        host.tree().land_in_place();
        Ring {
            state: State::new(),
            host,
            plays: None,
            picture: None,
            room: ((0.0, 0.0), 1.0, false),
            glyphs: GlyphStyle::Letters,
        }
    }

    pub fn open(&self) -> bool {
        self.state.open()
    }

    /// Open, or closed and still winding in: what [`Self::render`] goes by. The run loop gathers the
    /// facts only then. Input goes by [`Ring::open`]: a closing ring takes nothing.
    pub(crate) fn visible(&self) -> bool {
        self.open() || !self.painted().is_empty()
    }

    /// Copied, and read into a toggle's hint, only when they changed; the overlay config is parsed
    /// again only when its blob did.
    pub fn set_facts(&mut self, facts: &RingFacts) {
        self.state.hear(facts);
    }

    /// What the stream plays, for the top of the menu. Without it that has what the facts name.
    #[cfg(any(
        test,
        all(any(target_os = "linux", windows), feature = "vulkan-overlay")
    ))]
    pub(crate) fn set_plays(&mut self, plays: Option<&Plays>, picture: Option<Pic>) {
        if self.plays.as_ref() != plays {
            self.plays = plays.cloned();
        }
        self.picture = picture;
    }

    pub fn input(&mut self, input: RingInput) {
        self.tell(Msg::Input(input));
    }

    fn tell(&mut self, msg: Msg) -> Option<MenuPulse> {
        let pulse = self.state.step(msg);
        self.land();
        pulse
    }

    /// Closes the ring when it was idle for long, and takes back what it said. Once per frame, at its
    /// time, before [`Self::needs_frame`].
    pub(crate) fn tick_at(&mut self, now: Instant) {
        self.state.step(Msg::Time(now));
    }

    /// Whether the stream plays on a side of the console's screen, so the menu offers Split
    /// screen. A stream started outside the console has no split.
    pub fn offer_split(&mut self, on: bool) {
        self.state.split = on;
    }

    /// Split screen was picked: the host opens the map for the controller that opened the ring.
    pub fn take_map(&mut self) -> bool {
        std::mem::take(&mut self.state.map)
    }

    /// Runs the quick action `slot` as a press on its disc does ([`State::fire`]), whether the ring is
    /// open or not. [`Self::says`] is what it has to say. A key combination goes out with the modifiers
    /// `with` before its own keys, and nothing else has any.
    pub(crate) fn fire(&mut self, slot: &SlotId, with: impl Iterator<Item = &'static str>) {
        self.state.fire(slot);
        if let Some(RingCommand::Shortcut(keys)) = self.state.pending.back_mut() {
            let own: Vec<_> = keys.iter().map(|key| key_vk(key)).collect();
            let more = with.filter(|name| !own.contains(&key_vk(name)));
            keys.splice(0..0, more.map(String::from));
        }
    }

    /// Why the last quick action can't run, that it waits for a second press, or what it switched to.
    /// For two seconds.
    pub(crate) fn says(&self) -> Option<&str> {
        self.state.hint.as_deref()
    }

    /// The buttons of the keyboard row. An action looks as it does on the ring. A row that the person
    /// never edited has none.
    pub(crate) fn row(&self) -> Vec<RowButton> {
        let State { slots, armed, .. } = &self.state;
        let button = |slot: &RowSlot| match slot {
            RowSlot::Key(name) => Some(RowButton {
                does: Does::Key(Cap::of(name)?),
                name: key_legend(name),
                sign: None,
                off: false,
                armed: false,
            }),
            RowSlot::Action(slot) => {
                let spec = slots.spec(slot);
                Some(RowButton {
                    does: Does::Action(slot.clone()),
                    sign: view::sign(&spec),
                    off: !spec.enabled,
                    armed: armed.as_ref() == Some(&spec.id),
                    name: spec.label,
                })
            }
        };
        let row = slots.cfg.row.as_deref().unwrap_or_default();
        row.iter().filter_map(button).collect()
    }

    pub fn take_command(&mut self) -> Option<RingCommand> {
        self.state.pending.pop_front()
    }

    pub fn take_cmds(&mut self) -> Vec<ConsoleCmd> {
        std::mem::take(&mut self.state.cmds)
    }

    /// What the view shows now.
    fn props(&self) -> view::ViewProps {
        let (s, (size, scale, still)) = (&self.state, self.room);
        let twist = match s.stage {
            Stage::Turning(far) => Some(f64::from(far)),
            _ => None,
        };
        let lit = |i| f64::from(u8::from(s.highlight == Some(i)));
        view::ViewProps {
            open: s.open(),
            twist,
            discs: Discs {
                slots: (0..CENTRE).map(|k| s.slots.at(k)).collect(),
                armed: s.armed.clone(),
                clockwise: s.clockwise,
                still,
                edit: None,
            },
            lit: (0..=CENTRE).map(lit).collect(),
            mid: view::mid(s.centre, size, scale),
            k: f64::from(scale),
            label: s.label(),
            sheet: s.sheet,
            menu: (s.open() && s.sheet).then(|| self.menu_shown()),
        }
    }

    fn menu_shown(&self) -> view::Menu {
        let (s, ((w, h), scale, _)) = (&self.state, self.room);
        let k = f64::from(scale);
        let tabs: Vec<Tab> = s.tabs().into_iter().map(|(tab, _)| tab).collect();
        let tab = tabs.iter().position(|tab| *tab == s.tab()).unwrap_or(0);
        let tiles = s.items().into_iter();
        view::Menu {
            screen: (f64::from(w) / k, f64::from(h) / k),
            glyphs: self.glyphs,
            head: self.head(),
            facts: s.picture(),
            tabs,
            tab,
            tiles: tiles.map(|item| (item.clone(), s.tile(&item))).collect(),
            list: s.opened.as_ref().map(|of| (self.beside(of), s.choices())),
        }
    }

    /// The game over its host. A stream of the desktop has the host's name alone.
    fn head(&self) -> view::Head {
        let facts = self.state.slots.facts();
        let game = facts.streamed_game.as_ref().map(|(_, title)| title);
        let game = game.or(self.plays.as_ref().and_then(|p| p.game.as_ref()));
        let host = self.plays.as_ref().map_or(&facts.host_name, |p| &p.host);
        let (name, host) = match game {
            Some(game) => (game.clone(), host.clone()),
            None => (host.clone(), String::new()),
        };
        view::Head {
            picture: self.picture.clone(),
            name,
            host,
        }
    }

    /// Where the choices of the tile `of` stand: over the tile after it, from the same line on.
    fn beside(&self, of: &Item) -> Place {
        let items = self.state.items();
        let next = items.iter().skip_while(|item| *item != of).nth(1);
        let at = next.and_then(|item| self.host.peek().room_from(&item.id()));
        let k = f64::from(self.room.1);
        at.map_or(Place::Middle, |at| {
            Place::At(f64::from(at.left) / k, f64::from(at.top) / k)
        })
    }

    /// Sends focus where the last message asked for.
    fn land(&mut self) {
        let Some(id) = self.state.lands.take() else {
            return;
        };
        let (props, state) = (self.props(), &mut self.state);
        self.host.show(props);
        let step = |msg, _: &mut Outbox| state.step(msg);
        self.host.focus(&id, &mut Outbox::default(), step);
    }

    /// Consumed while open (the scrim), bar the pan and long-press offers it declines: a drag falls
    /// back to Scroll ticks, a slow tap stays a tap.
    pub(crate) fn pointer(&mut self, p: Pointer) -> bool {
        if !self.open() {
            return false;
        }
        match p.kind {
            PointerKind::PanStart { .. }
            | PointerKind::Pan { .. }
            | PointerKind::Fling { .. }
            | PointerKind::LongPress => return false,
            PointerKind::Back => drop(self.tell(Msg::Menu(MenuEvent::Back))),
            // A mouse that only crosses the menu chooses no tile.
            PointerKind::Move if self.state.sheet => {}
            _ => {
                let (props, state) = (self.props(), &mut self.state);
                let step = |msg, _: &mut Outbox| state.step(msg);
                self.host.pointer(props, p, &mut Outbox::default(), step);
                self.land();
            }
        }
        true
    }

    /// Pad vocabulary on keys. Always consumed while open, including unknown keys.
    ///
    /// Tab is the keyboard's own step, and the only one that visits every stop: the six
    /// discs then the centre. The arrows speak the pad's language, where the centre is a
    /// released stick rather than a direction.
    /// A held key's repeats step but never act: two repeats arm and fire End stream.
    pub fn key(&mut self, key: Key, repeat: bool) -> bool {
        if !self.open() {
            return false;
        }
        let turns = matches!(key, Key::Tab | Key::PageUp | Key::PageDown);
        let acts = matches!(key, Key::Escape | Key::Return | Key::Space | Key::Y);
        if repeat && (acts || turns && self.state.sheet) {
            return true;
        }
        if key == Key::Tab && !self.state.sheet {
            self.tell(Msg::Next);
            return true;
        }
        let ev = match key {
            Key::Escape => MenuEvent::Back,
            Key::Return | Key::Space => MenuEvent::Confirm,
            Key::Up => MenuEvent::Move(MenuDir::Up),
            Key::Down => MenuEvent::Move(MenuDir::Down),
            Key::Left => MenuEvent::Move(MenuDir::Left),
            Key::Right => MenuEvent::Move(MenuDir::Right),
            // In the menu, as on every page with tabs; on the ring the arm above took it.
            Key::Tab | Key::PageDown => MenuEvent::JumpForward,
            Key::PageUp => MenuEvent::JumpBack,
            Key::Y => MenuEvent::Secondary,
            _ => return true,
        };
        self.menu(ev);
        true
    }

    /// Pad while open: on the discs as [`State::step`] has it. In the menu its tiles take the moves,
    /// and L1 and R1 turn its tabs.
    pub fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if !self.open() {
            return None;
        }
        // The tabs turn wherever focus is in the menu.
        match ev {
            _ if !self.state.sheet => return self.tell(Msg::Menu(ev)),
            MenuEvent::JumpBack => return self.tell(Msg::Turn(-1)),
            MenuEvent::JumpForward => return self.tell(Msg::Turn(1)),
            _ => {}
        }
        let (props, state) = (self.props(), &mut self.state);
        let step = |msg, _: &mut Outbox| state.step(msg);
        let pulse = self.host.menu(props, ev, &mut Outbox::default(), step);
        self.land();
        pulse
    }

    /// Brings the picture to the state, for a window of `size` px. Answers whether
    /// [`Self::render`] would draw something else than it last did.
    pub(crate) fn needs_frame(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        (width, height): (u32, u32),
        scale: f32,
    ) -> bool {
        if !self.visible() {
            return false;
        }
        let rect = Rect::from_wh(width as f32, height as f32);
        self.room = ((rect.right, rect.bottom), scale, ui.reduce_motion);
        self.glyphs = ui.glyphs;
        self.host.show(self.props());
        (self.host.tree()).needs_frame(ui, fonts, rect, f64::from(scale))
    }

    /// Where the last frame drew, in the pixels of its canvas's surface.
    pub(crate) fn painted(&self) -> Ref<'_, [IRect]> {
        self.host.painted()
    }

    /// `scale` is the chrome scale.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        width: u32,
        height: u32,
        scale: f32,
        fonts: &Fonts,
        dt: f64,
    ) {
        if !self.visible() {
            return;
        }
        let rect = Rect::from_wh(width as f32, height as f32);
        self.room = ((rect.right, rect.bottom), scale, ui.reduce_motion);
        self.glyphs = ui.glyphs;
        let (props, k) = (self.props(), f64::from(scale));
        let step = |ring: &mut Ring, msg| {
            ring.state.step(msg);
            ring.props()
        };
        Host::frame(
            self,
            |r| &mut r.host,
            props,
            canvas,
            ui,
            fonts,
            rect,
            k,
            dt,
            step,
        );
    }
}
