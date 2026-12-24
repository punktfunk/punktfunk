//! In-stream quick-action ring (`design/touch-client-overlay.md`).
//!
//! Six slots plus a centre "More" that opens the sheet. A twist (`RingInput::Turn`)
//! drives the opening; an `Action::Ring` shortcut (`RingInput::Toggle`) opens it at the
//! window centre. A slot shows its icon, a pad type its pad mark, a shortcut its keycap
//! chord; a slot with none of these shows a short text label.
//!
//! [`state`] holds what the ring is doing and [`view`] is what it looks like. [`Ring`] is both to a
//! host.
//!
//! Contract: nothing is drawn while closed; every pointer event but a pan or long-press
//! offer is consumed while open (the scrim). Commands leave via [`Ring::take_command`];
//! host actions via [`Ring::take_cmds`].

mod spec;
mod state;
#[cfg(test)]
pub(crate) mod tests;
mod view;

use crate::input::Key;
use crate::model::ConsoleCmd;
use crate::pointer::{Pointer, PointerKind};
use crate::screens::Outbox;
use crate::theme::{Fonts, Frame};
use crate::view::Host;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use skia_safe::{Canvas, IRect, Rect};
pub(crate) use spec::Slots;
use state::{Msg, Stage, State, CENTRE};
use std::cell::Ref;
use std::time::Instant;
pub(crate) use view::{opens, Dial, Discs, Edit, LABEL_H};

/// The ring of quick actions over a stream. A host feeds it pad or key events and facts, draws it over
/// the stream once per frame, and drains its commands; it never touches the session itself.
pub struct Ring {
    state: State,
    host: Host<view::ViewProps>,
    /// Of the last frame: the window's size, px, its scale, and whether motion is reduced.
    room: ((f32, f32), f32, bool),
    /// Counts what changes the picture, for [`Self::damage`].
    asks: u64,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub fn new() -> Ring {
        let mut host = Host::new(view::View);
        // Nothing around the ring has a focus plate that its sheet's could come from.
        host.tree().land_in_place();
        Ring {
            state: State::new(),
            host,
            room: ((0.0, 0.0), 1.0, false),
            asks: 0,
        }
    }

    pub fn open(&self) -> bool {
        self.state.open()
    }

    /// Open, or closed and still winding in: what `render` and `damage` go by. The run loop
    /// gathers the facts only then. Input uses [`Ring::open`]: a closing ring takes nothing.
    pub(crate) fn visible(&self) -> bool {
        self.open() || !self.painted().is_empty()
    }

    /// Copied, and read into a toggle's hint, only when they changed; the overlay config is parsed
    /// again only when its blob did.
    pub fn set_facts(&mut self, facts: &RingFacts) {
        self.asks += u64::from(self.state.hear(facts));
    }

    pub fn input(&mut self, input: RingInput) {
        self.tell(Msg::Input(input));
    }

    fn tell(&mut self, msg: Msg) -> Option<MenuPulse> {
        self.asks += 1;
        self.state.step(msg)
    }

    /// [`Self::tick_at`] the time it is.
    pub fn tick(&mut self) {
        self.tick_at(Instant::now());
    }

    /// Closes the ring when it was idle for long, and takes back what it said. Once per frame, at its
    /// time, before `damage` is read.
    pub(crate) fn tick_at(&mut self, now: Instant) {
        let stands = |s: &State| (s.open(), s.armed.is_some(), s.hint.is_some());
        let was = stands(&self.state);
        self.state.step(Msg::Time(now));
        self.asks += u64::from(was != stands(&self.state) || self.host.restless());
    }

    /// Whether the stream plays on a side of the console's screen, so the sheet offers Split
    /// screen. A stream started outside the console has no split.
    pub fn offer_split(&mut self, on: bool) {
        self.asks += u64::from(self.state.offer_split(on));
    }

    /// Split screen was picked: the host opens the map for the controller that opened the ring.
    pub fn take_map(&mut self) -> bool {
        std::mem::take(&mut self.state.map)
    }

    pub fn take_command(&mut self) -> Option<RingCommand> {
        self.state.pending.pop_front()
    }

    pub fn take_cmds(&mut self) -> Vec<ConsoleCmd> {
        std::mem::take(&mut self.state.cmds)
    }

    /// 0 while nothing is drawn. Else another number wherever the next frame may differ from the
    /// last.
    pub fn damage(&self) -> u64 {
        if self.visible() {
            self.asks.max(1)
        } else {
            0
        }
    }

    /// What the view shows now.
    fn props(&self) -> view::ViewProps {
        let (s, (size, scale, still)) = (&self.state, self.room);
        let twist = match s.stage {
            Stage::Turning(far) => Some(f64::from(far)),
            _ => None,
        };
        let rows = match s.open() && s.sheet {
            true => s.sheet_rows(),
            false => Vec::new(),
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
            rows: rows
                .into_iter()
                .map(|row| (row.clone(), s.sheet_row_spec(&row)))
                .collect(),
        }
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
            // A mouse that only crosses the sheet chooses no row.
            PointerKind::Move if self.state.sheet => {}
            _ => {
                self.asks += 1;
                let (props, state) = (self.props(), &mut self.state);
                let step = |msg, _: &mut Outbox| state.step(msg);
                self.host.pointer(props, p, &mut Outbox::default(), step);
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
        if repeat && matches!(key, Key::Escape | Key::Return | Key::Space | Key::Y) {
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
            // In the sheet it is the list's next row; the ring arm above took it otherwise.
            Key::Tab => MenuEvent::Move(MenuDir::Down),
            Key::Y => MenuEvent::Secondary,
            _ => return true,
        };
        self.menu(ev);
        true
    }

    /// Pad while open: on the discs as [`State::step`] has it. In the sheet the list takes moves;
    /// Left/Right adjust a resolution row.
    pub fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if !self.open() {
            return None;
        }
        if !self.state.sheet {
            return self.tell(Msg::Menu(ev));
        }
        self.asks += 1;
        let (props, state) = (self.props(), &mut self.state);
        let step = |msg, _: &mut Outbox| state.step(msg);
        self.host.menu(props, ev, &mut Outbox::default(), step)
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
