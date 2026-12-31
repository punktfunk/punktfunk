//! Portable console driver: the object a host holds (`android-skia-console-port.md`).
//! Owns the shell and fonts; host-facing vocabulary only: a canvas + [`Viewport`]
//! per frame, [`MenuEvent`]s, [`PointerInput`], [`Key`]s and text in;
//! [`OverlayAction`]s out; [`SessionPhase`] edges back. The Vulkan session's
//! [`crate::SkiaOverlay`] and the Android GL host both sit on this; nothing here
//! knows a `VkImage`, an SDL event, or a JNI env.

use crate::model::{ConsoleBus, ConsoleCmd, ConsoleShared, HostRow};
use crate::screens::pair::{Offer, Pair};
use crate::screens::Screen;
use crate::shell::{ConsoleOptions, Shell};
use crate::theme::Fonts;
use crate::view::Hosted;
use anyhow::Result;
use pf_client_core::console::{OverlayAction, PointerInput, SessionPhase};
use pf_client_core::haptics::Feel;
use pf_client_core::menu_nav::{MenuEvent, PadInfo};
use pf_client_core::sides::{SideId, Sides, Who};
use punktfunk_core::config::GamepadPref;
use skia_safe::Canvas;
use std::time::{Duration, Instant};

pub use crate::input::Key;

/// Device family for the hint legend. Pointer has no source: a tap does not say
/// which buttons the other hand holds, so the legend stays as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSource {
    /// Glyphs follow the active pad's family.
    Pad,
    /// TV remote D-pad on Android; keyboard on desktop.
    Keys,
}

pub enum ConsoleEntry {
    /// Host list (`--browse`; Android Home).
    Home,
    /// The Games tab on this host's shelf (`--browse host`).
    /// `Box` because `HostRow` is larger than the other variant.
    Library(Box<HostRow>),
    /// [`Self::Library`] plus one connect to the host's desktop, raised before the first
    /// frame (`start_in = stream`, a link). Cancel or a refusal lands on the shelf
    /// underneath, and nothing retries.
    Stream(Box<HostRow>),
    /// [`Self::Stream`] into the title with this id, under its launch hold: a link to a
    /// game, a home-screen shortcut.
    Launch(Box<HostRow>, String),
    /// This host's Pair screen over the host list: a pairing the app asked for (the trust
    /// card's "Pair instead", a Mac host window). Back lands on Home.
    Pair(Box<HostRow>),
}

/// Host-side models and the command bus. Built before [`Console`]: handles are `Clone` +
/// thread-safe so the host can keep them on one thread and build the (not `Send`) console
/// on the draw thread.
#[derive(Clone, Default)]
pub struct ConsoleHandles {
    pub console: ConsoleShared,
    pub library: crate::library::LibraryShared,
    pub bus: ConsoleBus,
}

impl ConsoleHandles {
    pub fn new() -> ConsoleHandles {
        ConsoleHandles::default()
    }

    /// The handles of another console in this process, one per side of a split screen. It
    /// reads the same hosts and sends on the same bus. Its catalogue, its answers and its
    /// commands are its own.
    pub fn another(&self) -> ConsoleHandles {
        ConsoleHandles {
            console: self.console.another(),
            library: crate::library::LibraryShared::default(),
            bus: self.bus.another(),
        }
    }
}

/// Safe-area insets in device pixels. Chrome stays inside; the backdrop still paints
/// edge to edge. Zero on desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub insets: Insets,
    /// Device pixels per design unit. `None` uses `(height / 800).clamp(0.75, 3.0)`
    /// (Deck 1×, 4K TV 2.7×). A phone in hand should pass a density floor.
    pub scale: Option<f64>,
}

impl Viewport {
    pub fn plain(width: u32, height: u32) -> Viewport {
        Viewport {
            width,
            height,
            insets: Insets::default(),
            scale: None,
        }
    }
}

/// No input for this long: the console is being looked at, not used, and a host may
/// draw it at a reduced rate. Any input restores full rate on its own frame.
pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(10);

/// What console frames cost, closed once a [`FrameCost::WINDOW`]. Time the draw and its
/// flush, never the swap: a swap blocks on vsync and always reads as one panel period.
#[derive(Default)]
pub struct FrameCost {
    frames: u32,
    sum: Duration,
    peak: Duration,
    since: Option<Instant>,
}

/// One closed [`FrameCost`] window.
#[derive(Debug, PartialEq)]
pub struct FrameReport {
    pub frames: u32,
    pub window: Duration,
    pub mean_ms: f64,
    pub peak_ms: f64,
}

impl FrameCost {
    /// One line a minute is cheap enough to leave on for everyone.
    pub const WINDOW: Duration = Duration::from_secs(60);

    /// Adds one frame's cost; returns the window once it has run [`Self::WINDOW`].
    pub fn add(&mut self, cost: Duration, now: Instant) -> Option<FrameReport> {
        let since = *self.since.get_or_insert(now);
        self.frames += 1;
        self.sum += cost;
        self.peak = self.peak.max(cost);
        let window = now.duration_since(since);
        if window < Self::WINDOW {
            return None;
        }
        let report = FrameReport {
            frames: self.frames,
            window,
            mean_ms: self.sum.as_secs_f64() * 1000.0 / f64::from(self.frames),
            peak_ms: self.peak.as_secs_f64() * 1000.0,
        };
        *self = FrameCost::default();
        Some(report)
    }
}

pub struct Console {
    shell: Shell,
    fonts: Fonts,
}

impl Console {
    /// Not `Send` (Skia). Build on the thread that will draw. Sets the process's language from
    /// [`ConsoleOptions::languages`] before any text is built.
    pub fn new(
        opts: ConsoleOptions,
        entry: ConsoleEntry,
        handles: &ConsoleHandles,
    ) -> Result<Console> {
        if !opts.languages.is_empty() {
            pf_l10n::set_languages(&opts.languages);
        }
        let stream = stream_intent(&entry);
        let fetch = entry_fetch(&entry);
        let stack = entry_stack(entry, &opts.device.name);
        let mut shell = Shell::new(
            handles.console.clone(),
            handles.library.clone(),
            handles.bus.clone(),
            opts,
            stack,
        )?;
        if let Some(cmd) = fetch {
            shell.send_cmd(cmd);
        }
        match stream {
            Some(intent) => shell.start_connect_covered(intent),
            // A stream that Steam started ends in Steam, so its question waits for this start.
            None => shell.offer_wifi_lock(),
        }
        let fonts = crate::theme::build_fonts()?;
        Ok(Console { shell, fonts })
    }

    /// Hands the menu's sounds to `sink`. A host that never calls this offers no sound fonts.
    pub fn play_sounds_on(&mut self, sink: pf_client_core::menu_sound::Sink) {
        self.shell.play_sounds_on(sink);
    }

    /// The console with the host's own faces for what Geist lacks, ahead of the system's
    /// ([`crate::theme::build_fonts_with`]). A host with no system fonts chains it onto
    /// [`Console::new`], before the first frame.
    pub fn with_fallback_fonts(mut self, faces: &[&[u8]]) -> Result<Console> {
        self.fonts = crate::theme::build_fonts_with(faces)?;
        Ok(self)
    }

    /// Add faces for what Geist lacks to a live console, after the ones it holds. The next
    /// frame draws with them. On an error none is added.
    pub fn add_fallback_fonts(&mut self, faces: &[&[u8]]) -> Result<()> {
        self.fonts.add_fallback(faces)
    }

    /// The chars no face could draw since the last call, each once: what a host that fetches
    /// faces on demand fetches next.
    pub fn take_missing_chars(&self) -> String {
        self.fonts.take_missing()
    }

    /// A pad's event as the pad's letters mean it, for a host that takes a pad's event
    /// before the console does. [`Self::menu`] reads its own.
    pub fn by_letters(&self, event: MenuEvent) -> MenuEvent {
        self.shell.by_letters(event)
    }

    /// The family of the pad in hand, from a host that learns it between two frames: the
    /// pad's next press is read by its own letters. [`Self::frame`] names it every frame.
    pub fn pad_kind(&mut self, kind: Option<GamepadPref>) {
        self.shell.pad_kind = kind;
    }

    /// `pad` is the chip label; `None` means no controller.
    pub fn frame(
        &mut self,
        canvas: &Canvas,
        viewport: &Viewport,
        pad: Option<&str>,
        pad_pref: Option<GamepadPref>,
        pads: &[PadInfo],
    ) {
        self.shell
            .render_in(canvas, viewport, &self.fonts, pad, pad_pref, pads);
    }

    /// Draw every tab once into `canvas` before the first [`Self::frame`], so their GPU
    /// programs compile behind the host's splash rather than on first visit. A TV's GL driver
    /// compiles a program at first use, often tens of ms or more; the next frame overwrites
    /// what this draws.
    ///
    /// `frame_done` runs after each of the tour's ~50 frames. A GPU host flushes and waits
    /// there: the tray blurs copy the framebuffer every frame, Skia never reuses those copies
    /// on a Mali GL context, and one flush for the whole tour allocates them all at once.
    pub fn warm_up(
        &mut self,
        canvas: &Canvas,
        viewport: &Viewport,
        mut frame_done: impl FnMut(&Canvas),
    ) {
        self.shell
            .warm_up(canvas, viewport, &self.fonts, &mut frame_done);
    }

    /// One menu event from `source`, and the cue it raised for the pad that sent it. A pad
    /// sends its buttons by their place, and the console reads them by the pad's letters. ☰
    /// moves nothing, not even the glyph legend; on a device that plays one stream it opens
    /// the map that says so, with no call from the host.
    pub fn menu(&mut self, event: MenuEvent, source: InputSource) -> Option<Feel> {
        let event = match source {
            InputSource::Pad => self.shell.by_letters(event),
            InputSource::Keys => event,
        };
        if event == MenuEvent::Menu {
            self.shell.one_stream_map(source == InputSource::Pad);
            return None;
        }
        self.shell.note_input_source(source);
        let pulse = self.shell.handle_menu(event)?;
        self.shell.feel(pulse, Some(event))
    }

    /// A remote's OK, down and up. A press acts on release; held half a second it opens the
    /// focused card's menu. A source that only knows presses sends [`MenuEvent::Confirm`].
    pub fn ok(&mut self, down: bool, source: InputSource) -> Option<Feel> {
        self.shell.note_input_source(source);
        let pulse = self.shell.ok(down)?;
        self.shell.feel(pulse, None)
    }

    /// A cue no input call returned: a finger's press on this device, a result that arrived
    /// later. Drain after every input and every frame, and play each where
    /// [`Feel::hands`] says.
    pub fn take_feel(&mut self) -> Option<Feel> {
        self.shell.take_feel()
    }

    /// Pointer in surface pixels; the shell subtracts insets.
    pub fn pointer(&mut self, input: PointerInput) -> bool {
        self.shell.pointer_input(input)
    }

    pub fn key(&mut self, key: Key, shift: bool, repeat: bool) -> bool {
        self.shell.key(key, shift, repeat)
    }

    pub fn text(&mut self, text: &str) {
        self.shell.text_input(text);
    }

    /// An input method's text in progress for the open field, replacing the last; empty ends
    /// it. The field draws it at the caret, and [`Self::text`] commits it.
    pub fn preedit(&mut self, text: &str) {
        self.shell.preedit(text);
    }

    /// Nothing to back out of: focus is on a tab. A Back here asks to exit, and a TV hands
    /// the press to the system, which is why a host asks BEFORE it binds that button.
    pub fn at_root(&self) -> bool {
        self.shell.at_root()
    }

    /// A launch hold is up. A host with a stream view of its own keeps this console over it
    /// until the hold lets go with [`OverlayAction::ShowStream`].
    pub fn holds_launch(&self) -> bool {
        self.shell.holds_stream()
    }

    /// What the host waits on before the stream's first picture: the line on the connect card
    /// and on a launch hold, until [`Self::first_picture`].
    pub fn start_status(&mut self, status: punktfunk_core::quic::StartStatus) {
        self.shell.start_status(status);
    }

    /// The stream presented its first picture: the start line goes.
    pub fn first_picture(&mut self) {
        self.shell.first_picture();
    }

    /// A title this device's own host started is up and the console has let go: a host draws
    /// no frame, closes its pads and lets the screen saver run until this turns false.
    pub fn playing_here(&self) -> bool {
        self.shell.playing_here()
    }

    /// The window gained or lost focus. Focus alone decides nothing; one regained after it was
    /// lost while a title plays here brings the console back over it.
    pub fn focus(&mut self, gained: bool) {
        self.shell.focus(gained);
    }

    /// True while a field is being edited: keep IME / SDL text-input started, and
    /// route printable keys as text, not [`Key`]s.
    pub fn editing(&self) -> bool {
        self.shell.editing()
    }

    /// The field [`Self::editing`] has open for the device's own keyboard: label, text so far,
    /// and whether it takes digits. `None` where the console draws the keyboard, or the host
    /// would open a second one over it.
    pub fn system_field(&self) -> Option<crate::screens::EditField> {
        self.shell
            .edit_field()
            .filter(|_| self.shell.device.system_keyboard)
    }

    pub fn session_phase(&mut self, phase: SessionPhase) {
        self.shell.session_phase(phase);
    }

    /// Drain after every input and every frame.
    pub fn take_action(&mut self) -> Option<OverlayAction> {
        self.shell.take_action()
    }

    /// The host splits the screen, or its sides changed. `this` is the side this console draws,
    /// `plays` what each side streams. With one side the console draws as it always has, bar
    /// the hint tray's ☰ entry for the map.
    pub fn set_sides(
        &mut self,
        sides: &Sides,
        this: SideId,
        plays: impl Fn(SideId) -> Option<crate::Plays>,
    ) {
        self.shell.set_sides(sides, this, plays);
    }

    /// Opens the map for `who` over this console: the run loop calls it on ☰ and for whom
    /// [`Self::map_asked`] names. Until it closes, send this console only `who`'s menu events.
    pub fn open_map(&mut self, sides: &Sides, who: Who) {
        self.shell.open_map(sides, who);
    }

    /// Who the open map is for; `None` while it is closed.
    pub fn map_open(&self) -> Option<Who> {
        self.shell.map_open()
    }

    /// Closes the map unanswered, as when its controller disconnects: [`Self::take_map_action`]
    /// hears nothing of it.
    pub fn close_map(&mut self) {
        self.shell.close_map();
    }

    /// Drain after every input: what the map asks of `Sides` and the sides' streams.
    pub fn take_map_action(&mut self) -> Option<crate::MapAction> {
        self.shell.take_map_action()
    }

    /// Draws the compact map across the foot of a `w` × `h` px window, over every side, `dt`
    /// seconds after it last drew: the run loop calls it on any console after the sides drew.
    pub fn draw_map(
        &mut self,
        canvas: &Canvas,
        map: &mut crate::Map,
        (w, h): (u32, u32),
        pads: &[PadInfo],
        dt: f64,
    ) {
        let map = self.shell.over_window(map, (w, h), pads);
        map.draw(canvas, &self.fonts, dt);
    }

    /// `compact`, else this console's open map, alone in a `w` × `h` canvas over whatever is
    /// under it: a host whose console is off screen during a stream draws the map this way.
    /// `false` with no map to draw.
    pub fn draw_map_alone(
        &mut self,
        canvas: &Canvas,
        compact: Option<&mut crate::Map>,
        w: u32,
        h: u32,
        pads: &[PadInfo],
    ) -> bool {
        self.fonts.begin_frame();
        (self.shell).draw_map_alone(canvas, compact, (w, h), &self.fonts, pads)
    }

    /// Who asked for the map: a controller by OK on the chip, or the keyboard, whose are a click
    /// and a touch there and on the hint tray's ☰.
    pub fn map_asked(&mut self) -> Option<Who> {
        self.shell.map_asked()
    }

    /// What a screen reader should speak for the focused row: its label, then its value.
    ///
    /// Poll it and speak only when the string changes — a reader that repeats itself is
    /// worse than silence. `None` is a focus this driver does not describe (or a takeover
    /// holding the input), and the host then says nothing at all.
    pub fn focus_announcement(&mut self) -> Option<String> {
        self.shell.focus_announcement()
    }

    /// No menu, pointer, key or text input for `IDLE_AFTER` (10 s), and the screen in front does not
    /// move by itself.
    pub fn idle(&self) -> bool {
        self.shell.idle() && !self.shell.top().is_some_and(|s| s.view().moves())
    }

    /// Console is off screen; the shell keeps its stack for return.
    pub fn in_stream(&self) -> bool {
        self.shell.in_stream
    }

    /// Replace the stack with `entry` (deep link, or return to the shelf a game launched from).
    /// A return to the shelf already on top keeps it: the stack outlives the stream, and a
    /// rebuilt shelf starts empty and fetches again.
    pub fn navigate(&mut self, entry: ConsoleEntry) {
        if already_showing(self.shell.top(), &entry) {
            return;
        }
        let stream = stream_intent(&entry);
        let fetch = entry_fetch(&entry);
        let stack = entry_stack(entry, self.shell.device_name());
        if let Some(cmd) = fetch {
            self.shell.send_cmd(cmd);
        }
        self.shell.replace_stack(stack);
        if let Some(intent) = stream {
            self.shell.start_connect_covered(intent);
        }
    }

    /// Ask the player something a system alert would put out of a pad's reach. The answer
    /// arrives as [`ConsoleCmd::PromptAnswer`].
    pub fn prompt(&mut self, prompt: crate::screens::prompt::Prompt) {
        let question = crate::screens::prompt::Question::new(prompt);
        let screen = Screen::Prompt(crate::view::Hosted::of(question));
        self.shell.push_screen(screen);
    }

    /// Skia resource-cache budget for the host `DirectContext`. The shell only carries it.
    pub fn gpu_cache_bytes(&self) -> usize {
        self.shell.gpu_cache_bytes
    }

    /// Shell and fonts for the Vulkan overlay: stream chrome uses the same fonts; the
    /// overlay holds the shell as `Option`.
    #[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
    pub(crate) fn into_parts(self) -> (Shell, Fonts) {
        (self.shell, self.fonts)
    }
}

/// The connect a [`ConsoleEntry::Stream`] or [`ConsoleEntry::Launch`] carries: the one a
/// press on the row's card raises, its pin's preset included. Built from the entry's own
/// row, never from `Shell::hosts` — that list is empty until the first `sync()`. This
/// device's own host has no desktop to stream: that entry is its shelf alone.
fn stream_intent(entry: &ConsoleEntry) -> Option<crate::screens::ConnectIntent> {
    use crate::screens::ConnectIntent;
    match entry {
        ConsoleEntry::Stream(host) if !host.local => Some(ConnectIntent::to_host(host, None)),
        ConsoleEntry::Launch(host, id) => {
            Some(ConnectIntent::to_host(host, Some((id, &host.name))))
        }
        _ => None,
    }
}

/// The fetch a shelf entry needs. Nothing else loads a pushed shelf.
fn entry_fetch(entry: &ConsoleEntry) -> Option<ConsoleCmd> {
    let (ConsoleEntry::Library(host) | ConsoleEntry::Stream(host) | ConsoleEntry::Launch(host, _)) =
        entry
    else {
        return None;
    };
    Some(ConsoleCmd::fetch_library(host))
}

fn entry_stack(entry: ConsoleEntry, device_name: &str) -> Vec<Screen> {
    match entry {
        ConsoleEntry::Home => vec![Screen::Home(crate::screens::home::HomeScreen::new())],
        ConsoleEntry::Pair(host) => vec![
            Screen::Home(crate::screens::home::HomeScreen::new()),
            Screen::Pair(Hosted::of(Pair::new(&host, device_name, Offer::Any))),
        ],
        // The Games tab's root.
        ConsoleEntry::Library(host)
        | ConsoleEntry::Stream(host)
        | ConsoleEntry::Launch(host, _) => vec![Screen::Library(
            crate::screens::library::LibraryScreen::new(&host),
        )],
    }
}

/// A [`ConsoleEntry::Library`] whose shelf is `top`. A `Stream` or `Launch` entry always
/// re-roots: it carries a connect the caller expects to start.
fn already_showing(top: Option<&Screen>, entry: &ConsoleEntry) -> bool {
    match (top, entry) {
        (Some(Screen::Library(lib)), ConsoleEntry::Library(host)) => lib.shelf_of(host),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::menu_nav::MenuDir;

    #[test]
    fn frame_cost_closes_once_a_window() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut c = FrameCost::default();
        assert_eq!(c.add(ms(2), t0), None);
        assert_eq!(c.add(ms(6), t0 + Duration::from_secs(30)), None);
        let r = c.add(ms(4), t0 + FrameCost::WINDOW).expect("window closed");
        assert_eq!((r.frames, r.window), (3, FrameCost::WINDOW));
        assert!((r.mean_ms - 4.0).abs() < 1e-9 && (r.peak_ms - 6.0).abs() < 1e-9);
        // The next frame opens a fresh window.
        assert_eq!(c.add(ms(1), t0 + FrameCost::WINDOW * 2), None);
    }

    fn row() -> HostRow {
        HostRow {
            id: Some("rec-1".into()),
            addr: "10.0.0.5".into(),
            ..HostRow::fixture("aa", "Desk")
        }
    }

    /// A launch entry is the stream entry into a title: the same shelf and fetch, a connect
    /// that names the title, and the row's pin as its preset.
    #[test]
    fn a_launch_entry_connects_into_its_title() {
        let pinned = HostRow {
            pin: Some(crate::model::PresetChip {
                id: "p1".into(),
                name: "Couch".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..row()
        };
        let entry = ConsoleEntry::Launch(Box::new(pinned), "steam:570".into());
        let intent = stream_intent(&entry).expect("a connect");
        assert_eq!(intent.launch.as_deref(), Some("steam:570"));
        assert_eq!(intent.preset.as_deref(), Some("p1"));
        assert!(entry_fetch(&entry).is_some());
        let stack = entry_stack(entry, "d");
        assert!(matches!(stack.as_slice(), [Screen::Library(_)]));
    }

    /// Stream is the Library stack plus the desktop connect a press on the card raises. A
    /// shelf or the host list raises none.
    #[test]
    fn only_a_stream_entry_carries_a_connect() {
        assert!(stream_intent(&ConsoleEntry::Home).is_none());
        assert!(stream_intent(&ConsoleEntry::Library(Box::new(row()))).is_none());

        let intent =
            stream_intent(&ConsoleEntry::Stream(Box::new(row()))).expect("a desktop connect");
        assert_eq!(intent.addr, "10.0.0.5");
        assert_eq!(intent.launch, None);
        assert_eq!(intent.preset, None);
        assert_eq!(intent.title, "Desk");
        let here = HostRow {
            local: true,
            ..row()
        };
        assert!(
            stream_intent(&ConsoleEntry::Stream(Box::new(here))).is_none(),
            "this device's own host opens on its games"
        );
    }

    /// A shelf entry loads its own library; the host list fetches nothing.
    #[test]
    fn a_shelf_entry_carries_its_fetch() {
        assert!(entry_fetch(&ConsoleEntry::Home).is_none());
        for entry in [
            ConsoleEntry::Library(Box::new(row())),
            ConsoleEntry::Stream(Box::new(row())),
        ] {
            let Some(ConsoleCmd::FetchLibrary {
                addr, mgmt, fp_hex, ..
            }) = entry_fetch(&entry)
            else {
                panic!("a shelf entry fetches its library");
            };
            assert_eq!(
                (addr.as_str(), mgmt, fp_hex.as_str()),
                ("10.0.0.5", 47990, "aa")
            );
        }
    }

    /// Both host entries land on the Games tab's shelf, so B leaves a cancelled stream
    /// on the shelf rather than on the host list.
    #[test]
    fn a_stream_entry_opens_the_same_stack_as_library() {
        for entry in [
            ConsoleEntry::Library(Box::new(row())),
            ConsoleEntry::Stream(Box::new(row())),
        ] {
            let stack = entry_stack(entry, "d");
            assert!(matches!(stack.as_slice(), [Screen::Library(_)]));
        }
    }

    /// A pairing the app asks for opens Pair over Home, so Back lands on the host list. It
    /// fetches nothing and connects nothing.
    #[test]
    fn a_pair_entry_opens_pair_over_home() {
        let entry = ConsoleEntry::Pair(Box::new(row()));
        assert!(entry_fetch(&entry).is_none());
        assert!(stream_intent(&entry).is_none());
        let stack = entry_stack(entry, "d");
        assert!(matches!(
            stack.as_slice(),
            [Screen::Home(_), Screen::Pair(_)]
        ));
    }

    fn den() -> HostRow {
        HostRow::fixture("bb", "Den")
    }

    /// A console at Home over two paired hosts, Desk under the row, its first frame drawn.
    fn at_home() -> (ConsoleHandles, Console) {
        crate::screens::settings::tests::fake_home();
        let handles = ConsoleHandles::new();
        handles.console.set_hosts(vec![row(), den()]);
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        opts.store = Some(std::sync::Arc::new(crate::store::SnapshotStore::new(
            Default::default(),
            Vec::new(),
        )));
        let mut console = Console::new(opts, ConsoleEntry::Home, &handles).unwrap();
        draw(&mut console);
        (handles, console)
    }

    fn draw(console: &mut Console) {
        let mut surface = skia_safe::surfaces::raster_n32_premul((480, 300)).unwrap();
        console.frame(
            surface.canvas(),
            &Viewport::plain(480, 300),
            None,
            None,
            &[],
        );
    }

    /// One keyboard types into a field: a host that opens its own hears of the field, and a
    /// host whose keyboard the console draws hears only that typing began.
    #[test]
    fn a_field_reaches_the_host_only_for_its_own_keyboard() {
        use crate::bridge::Published;
        let raised = |system_keyboard: bool| {
            let (_handles, mut console) = at_home();
            console.shell.device.system_keyboard = system_keyboard;
            let store = crate::store::SnapshotStore::new(Default::default(), Vec::new());
            let mut published = Published::new(&console, &store);
            let named = crate::screens::preset::PresetName::new(&console.shell.device);
            let named = Screen::PresetName(crate::view::Hosted::of(named));
            console.shell.push_screen(named);
            draw(&mut console);
            let mut events = Vec::new();
            published.publish(&mut console, &store, |e| events.push(e.to_json()));
            let has = |name: &str| events.iter().any(|e| e.starts_with(name));
            (has(r#"{"edit_text":"#), has(r#"{"editing":true}"#))
        };
        assert_eq!(raised(true), (true, true));
        assert_eq!(raised(false), (false, true));
    }

    /// A screen drawn from a component moves until its tree stands, whatever set it going.
    #[test]
    fn a_screen_says_when_it_moves() {
        crate::textprobe::set_bare(true);
        let (handles, mut console) = at_home();
        console.shell.fake_clock = Some((100.0, 1.0 / 60.0));
        let now = |console: &Console| console.shell.top().is_some_and(|s| s.view().moves());
        let stands = |console: &mut Console, what: &str| {
            assert!(now(console), "{what}");
            let frames = (0..200).find(|_| {
                // Each host answers at once: a list on its way moves too.
                for asked in fetches(&handles.bus) {
                    handles.library.set_games(&asked, vec![title("a:1")]);
                }
                draw(console);
                !now(console)
            });
            assert!(frames.is_some_and(|n| n > 2), "{what}: {frames:?} frames");
        };
        let titles = |console: &mut Console, of: Vec<_>| {
            handles.library.set_games(&handles.library.req(), of);
            draw(console);
        };
        titles(&mut console, vec![title("a:1"), title("a:2")]);
        (0..60).for_each(|_| draw(&mut console));
        assert!(!now(&console), "a frame in which nothing changed");
        console.menu(MenuEvent::Move(MenuDir::Down), InputSource::Pad);
        stands(&mut console, "a step");
        titles(&mut console, Vec::new());
        stands(&mut console, "a row leaves");
        let presets = crate::screens::bind_preset::BindPreset::new(
            "aa".into(),
            "Desk".into(),
            vec![crate::store::PresetEntry::named("p1", "Work")],
        );
        let presets = crate::view::Hosted::of(presets);
        console.shell.push_screen(Screen::BindPreset(presets));
        stands(&mut console, "the rows arrive");
        crate::textprobe::set_bare(false);
    }

    /// The library fetches waiting on the bus, by key.
    fn fetches(bus: &ConsoleBus) -> Vec<crate::model::RequestKey> {
        (bus.drain().into_iter())
            .filter_map(|c| match c {
                ConsoleCmd::FetchLibrary { req, .. } => Some(req),
                _ => None,
            })
            .collect()
    }

    fn title(id: &str) -> crate::LibraryGame {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "store": "steam", "launcher": false, "icon": "",
            "platform": null, "running": false
        }))
        .unwrap()
    }

    /// A deep link's fetch is the model's: back on the Hosts tab, the row's shelf for the other
    /// host asks again rather than showing the linked host's games under its card.
    #[test]
    fn a_deep_links_fetch_moves_the_hosts_shelf_on() {
        let (handles, mut console) = at_home();
        let desk = fetches(&handles.bus);
        assert_eq!(desk.len(), 1, "the row asks for the games under it");
        console.navigate(ConsoleEntry::Library(Box::new(den())));
        let linked = fetches(&handles.bus);
        assert_eq!(
            handles.library.req(),
            linked[0],
            "the model is on the link's fetch"
        );
        console.menu(MenuEvent::JumpBack, InputSource::Pad);
        draw(&mut console);
        let again = fetches(&handles.bus);
        assert_eq!(
            again.iter().map(|r| r.host.as_str()).collect::<Vec<_>>(),
            [desk[0].host.as_str()],
            "the parked row asks for its own host again"
        );
    }

    /// A catalog that comes back for a host the console has moved off is dropped by its key;
    /// the host on screen still gets its own.
    #[test]
    fn a_late_catalog_for_a_host_left_behind_is_dropped_by_key() {
        let (handles, mut console) = at_home();
        let left = fetches(&handles.bus).remove(0);
        console.navigate(ConsoleEntry::Library(Box::new(den())));
        let shown = fetches(&handles.bus).remove(0);
        handles.library.set_games(&left, vec![title("left:1")]);
        handles.library.set_phase(&left, crate::LibraryPhase::Ready);
        let snap = handles.library.snapshot();
        assert!(snap.games.is_empty(), "the left host's titles never land");
        assert!(matches!(snap.phase, crate::LibraryPhase::Loading));
        handles.library.set_games(&shown, vec![title("den:1")]);
        draw(&mut console);
        let ids: Vec<String> = (handles.library.snapshot().games.iter())
            .map(|g| g.id.clone())
            .collect();
        assert_eq!(ids, [crate::library::DESKTOP_ID, "den:1"]);
    }

    /// Returning to the shelf on top keeps it (its posters survive the stream); another
    /// host's shelf, a Stream entry, or a Home top re-roots.
    #[test]
    fn a_library_entry_for_the_shelf_on_top_is_a_no_op() {
        let stack = entry_stack(ConsoleEntry::Library(Box::new(row())), "d");
        let top = stack.last();
        assert!(already_showing(
            top,
            &ConsoleEntry::Library(Box::new(row()))
        ));
        assert!(!already_showing(
            top,
            &ConsoleEntry::Stream(Box::new(row()))
        ));
        let other = HostRow {
            key: "bb".into(),
            ..row()
        };
        assert!(!already_showing(
            top,
            &ConsoleEntry::Library(Box::new(other))
        ));
        let home = Screen::Home(crate::screens::home::HomeScreen::new());
        assert!(!already_showing(
            Some(&home),
            &ConsoleEntry::Library(Box::new(row()))
        ));
    }
}
