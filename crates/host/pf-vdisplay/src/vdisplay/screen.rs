//! A screen the host opens for a client: the mode it asks for, the glass the client shows the
//! picture on, whose screen it is, and the scale it starts at.
//!
//! The registry builds one at acquire ([`Screen::resolve`]) and hands it to the backend it
//! calls: `create`, and a kept display's `resize_kept` or `rejoin_kept`. A backend reads the
//! mode from it, and the glass where it passes a size on: gamescope to Steam, Windows and macOS
//! into the display they declare.
//!
//! The scale is decided here and nowhere else. Each compositor's row names its [`Order`]: what
//! the host reads before it asks the compositor for a scale, and in which order. A backend
//! hands [`Screen::scale`] what the compositor shows ([`Live`]) and sets the answer. It hands
//! [`Screen::note`] a scale to remember. The scale-map key a screen's scale lives under is
//! picked here too.

#[path = "screen/panel_scale.rs"]
mod panel_scale;
#[path = "screen/scale_map.rs"]
mod scale_map;

use crate::{DisplayKind, Mode};
use panel_scale::{backing_for_panel, for_panel, same};
use scale_map::{scale_key, scales, sized_scale_key};

/// What a client says of the glass a picture is on, in millimetres, width then height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Glass {
    /// The size the picture has on the glass. `None` is unknown.
    pub picture: Option<(u16, u16)>,
    /// The size of the whole monitor the picture is on, larger than the picture's for a
    /// window. `None` takes the picture for it.
    pub monitor: Option<(u16, u16)>,
}

/// How a compositor's new screen gets its scale: what the host reads, in which order. Each
/// compositor's row names one ([`crate::Compositor`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
    /// The compositor takes no scale from the host.
    TakesNone,
    /// The host tells the compositor how large the glass is, and it scales itself.
    TellsSize,
    /// The scale that fits the glass, unless the shown scale is one the player set: any other
    /// than the one the host set last on this output, or on any output while KWin files one
    /// setup for all of them.
    FitsUnlessSetByHand,
    /// The scale saved for this screen, else the operator's for the device, else the one that
    /// fits the glass.
    SavedThenOperatorsThenFits,
    /// The operator's scale for the device, else the one that fits the glass while the
    /// compositor shows the output at 1.
    OperatorsThenFitsAtOne,
    /// The scale that fits the glass while the compositor shows the output at 1.
    FitsAtOne,
    /// The count of `1/n` nearest the scale that fits the glass, that divides both sides into
    /// whole pixels ([`in_steps`]).
    FitsInSteps(u32),
    /// The scale saved for this device at this size, to a whole percent.
    Saved,
    /// Pixels to a point as macOS draws a monitor of this size, 1 or 2, times the zoom saved
    /// for the device ([`Screen::note`]).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Backing,
}

impl Order {
    /// Whether the operator's scale for a device is read.
    pub(crate) fn reads_operators(self) -> bool {
        matches!(
            self,
            Order::SavedThenOperatorsThenFits | Order::OperatorsThenFitsAtOne
        )
    }
}

/// Proof that a call comes from the screen. Only this module can make one.
pub(crate) struct ByScreen(());

/// What the compositor shows of a screen a backend made.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Live<'a> {
    /// The size the screen was made at, in pixels.
    pub(crate) made: (u32, u32),
    /// The scale the compositor shows it at. `None`: not read.
    pub(crate) shown: Option<f64>,
    /// KWin: the output's name.
    pub(crate) output: Option<&'a str>,
    /// KWin: whether other outputs of ours exist. `None`: the read failed.
    pub(crate) others: Option<bool>,
}

impl Live<'_> {
    /// A screen made at `made`, shown at `shown`.
    pub(crate) fn new(made: (u32, u32), shown: Option<f64>) -> Self {
        Live {
            made,
            shown,
            output: None,
            others: None,
        }
    }
}

/// Scale-map key of the scale the host set last on any KWin output.
const KWIN_LAST: &str = "kwin";
/// Scale-map key set to 1 once two KWin outputs of ours were seen at once. From then on KWin
/// keeps a stored setup per output name, so [`KWIN_LAST`] no longer comes back on a lone one.
const KWIN_APART: &str = "kwin-apart";

/// One screen a backend makes or hands on, as the registry asked for it.
#[derive(Clone, Debug)]
pub struct Screen {
    mode: Mode,
    glass: Glass,
    /// The identity the screen is made for: a device's, or a further screen's own.
    who: Option<[u8; 32]>,
    order: Order,
    /// Mutter: the scale-map key, from the asked mode under the identity policy at acquire.
    asked_key: Option<String>,
}

impl Screen {
    /// The screen `who` asks of a `kind` display at `mode`, on `glass`. `who` is a device's
    /// identity, or a further screen's own. A compositor of its own that takes no scale says
    /// once per process that the glass goes unused.
    pub fn resolve(kind: DisplayKind, mode: Mode, who: Option<[u8; 32]>, glass: Glass) -> Screen {
        let order = kind.scale_order();
        let unused = glass.picture.is_some() && order == Order::TakesNone && !kind.mirrors();
        if unused && crate::backend::first_time("scale", kind) {
            tracing::info!(
                backend = kind.name(),
                cause = "the compositor takes no scale from the host",
                "scale for the client's glass not set"
            );
        }
        let asked_key = (order == Order::SavedThenOperatorsThenFits).then(|| {
            let size = (mode.width, mode.height);
            scale_key(who, size, crate::policy::Identity::Shared)
        });
        Screen {
            mode,
            glass,
            who,
            order,
            asked_key,
        }
    }

    /// A screen of nobody's at `mode`, with no glass: for a probe, a test or an experiment
    /// that opens a display outside the registry.
    pub fn without_client(kind: DisplayKind, mode: Mode) -> Screen {
        Screen::resolve(kind, mode, None, Glass::default())
    }

    /// The scale a `kind` screen of `px` pixels, `mm` large on the client's glass, starts at
    /// before anything is set or saved for it: the room an arrangement pass keeps for a screen
    /// still to build. A fresh output shows 1, alone. Mutter snaps the scale afterwards to one
    /// that divides the mode, a logical pixel or two away.
    pub(crate) fn predict(kind: DisplayKind, px: (u32, u32), mm: Option<(u16, u16)>) -> f64 {
        let fresh = Given {
            px,
            glass: Glass {
                picture: mm,
                monitor: None,
            },
            operators: None,
            saved: None,
            shown: Some(1.0),
            last: None,
            others: Some(false),
            apart: false,
        };
        decide(kind.scale_order(), &fresh).unwrap_or(1.0)
    }

    /// The mode asked for.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The glass the client shows the picture on.
    pub fn glass(&self) -> Glass {
        self.glass
    }

    /// Pixels to a point macOS draws this screen at by default: 1 or 2.
    #[cfg(target_os = "macos")]
    pub(crate) fn backing(&self) -> u32 {
        backing_for_panel((self.mode.width, self.mode.height), self.glass)
    }

    /// The scale to put the screen `live` shows at, `None` to leave the one shown. The first
    /// time KWin shows two outputs of ours together is marked in the scale map here.
    pub(crate) fn scale(&self, live: &Live) -> Option<f64> {
        let mut given = Given {
            px: live.made,
            glass: self.glass,
            operators: None,
            saved: None,
            shown: live.shown,
            last: None,
            others: live.others,
            apart: false,
        };
        if self.order.reads_operators() {
            let device = crate::policy::fp_hex(self.who);
            let policy = crate::policy::prefs().get();
            given.operators = policy.operators_scale(device.as_deref(), ByScreen(()));
        }
        match self.order {
            Order::FitsUnlessSetByHand => {
                let mut map = scales().lock().unwrap_or_else(|e| e.into_inner());
                if live.others == Some(true) && map.get(KWIN_APART).is_none() {
                    map.set(KWIN_APART, 1.0);
                }
                given.apart = map.get(KWIN_APART).is_some();
                given.saved = live.output.and_then(|o| map.get(&kwin_key(o)));
                given.last = map.get(KWIN_LAST);
            }
            Order::SavedThenOperatorsThenFits | Order::Saved | Order::Backing => {
                let key = self.key(live);
                let map = scales().lock().unwrap_or_else(|e| e.into_inner());
                given.saved = key.and_then(|k| map.get(&k));
            }
            _ => {}
        }
        decide(self.order, &given)
    }

    /// Remember the scale `live` shows under this screen's key, for the next screen made for
    /// the same device. On KWin it is the host's own scale, on that output and on any. On macOS
    /// it is the zoom, the shown scale over the one macOS draws at by default: one pick then
    /// holds at every size the device streams at.
    pub(crate) fn note(&self, live: &Live) {
        let Some(shown) = live.shown else {
            return;
        };
        let mut map = scales().lock().unwrap_or_else(|e| e.into_inner());
        if self.order == Order::FitsUnlessSetByHand {
            if let Some(output) = live.output {
                map.set(&kwin_key(output), shown);
                map.set(KWIN_LAST, shown);
            }
        } else if let Some(key) = self.key(live) {
            let by_default = match self.order {
                Order::Backing => f64::from(backing_for_panel(live.made, self.glass)),
                _ => 1.0,
            };
            map.set(&key, shown / by_default);
        }
    }

    /// Whether a scale noted for the screen `live` shows is kept. A Windows display of a
    /// device with no identity of its own keeps none: other devices use it too.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn remembers(&self, live: &Live) -> bool {
        match self.order {
            Order::FitsUnlessSetByHand => live.output.is_some(),
            _ => self.key(live).is_some(),
        }
    }

    /// The key of the screen's saved scale: Mutter's from the asked mode, a Windows display's
    /// from the size it runs at.
    fn key(&self, live: &Live) -> Option<String> {
        match self.order {
            Order::SavedThenOperatorsThenFits => self.asked_key.clone(),
            Order::Saved => {
                let per_client = crate::policy::Identity::PerClient;
                sized_scale_key(self.who, live.made, per_client)
            }
            Order::Backing => {
                let per_client = crate::policy::Identity::PerClient;
                Some(scale_key(self.who, live.made, per_client))
            }
            _ => None,
        }
    }
}

/// The scale-map key of the scale the host set last on the KWin output `name`.
fn kwin_key(name: &str) -> String {
    format!("kwin:{name}")
}

/// What a screen's scale is decided from.
#[derive(Clone, Copy, Debug)]
struct Given {
    /// The screen's size in pixels.
    px: (u32, u32),
    glass: Glass,
    /// The scale the operator set for the device.
    operators: Option<f64>,
    /// The scale saved in the scale map under this screen's key.
    saved: Option<f64>,
    /// The scale the compositor shows the output at. `None`: not read.
    shown: Option<f64>,
    /// KWin: the scale the host set last on any KWin output.
    last: Option<f64>,
    /// KWin: whether other outputs of ours exist. `None`: the read failed.
    others: Option<bool>,
    /// KWin: whether two outputs of ours were ever seen together.
    apart: bool,
}

/// The scale `order` answers from `given`, `None` to leave the one shown.
fn decide(order: Order, given: &Given) -> Option<f64> {
    let fits = || for_panel(given.px, given.glass.picture);
    let unscaled = given.shown.is_some_and(|s| same(s, 1.0));
    match order {
        Order::TakesNone | Order::TellsSize => None,
        Order::FitsUnlessSetByHand => {
            let last = last_for(given.others, given.apart, given.last);
            kwin_scale(given.shown?, given.saved, last, fits())
        }
        Order::SavedThenOperatorsThenFits => given.saved.or(given.operators).or_else(fits),
        Order::OperatorsThenFitsAtOne => given.operators.or(fits().filter(|_| unscaled)),
        Order::FitsAtOne => fits().filter(|_| unscaled),
        Order::FitsInSteps(n) => Some(in_steps(fits(), given.px, n)),
        Order::Saved => given.saved.map(|s| (s * 100.0).round() / 100.0),
        Order::Backing => {
            let by_default = f64::from(backing_for_panel(given.px, given.glass));
            Some(by_default * given.saved.unwrap_or(1.0))
        }
    }
}

/// The scale the host set last on any KWin output, `last`, when KWin can have given it to this
/// one. KWin files one stored setup for all its virtual outputs until two exist at once, so
/// that happens only on a lone output (`others` is `Some(false)`) before two were ever seen
/// together (`apart`).
fn last_for(others: Option<bool>, apart: bool, last: Option<f64>) -> Option<f64> {
    last.filter(|_| others == Some(false) && !apart)
}

/// The scale to put a KWin output at, or `None` to leave it. `at` is the scale KWin gave the
/// output, `fits` the scale the client's glass wants. `here` is the scale the host set last
/// on an output of this name (`None`: never, so KWin's own 1). `last` is [`last_for`]. Any
/// other scale is the player's and stays.
fn kwin_scale(at: f64, here: Option<f64>, last: Option<f64>, fits: Option<f64>) -> Option<f64> {
    let want = fits.unwrap_or(1.0);
    let ours = same(at, here.unwrap_or(1.0)) || last.is_some_and(|l| same(at, l));
    (ours && !same(at, want)).then_some(want)
}

/// The count of `1/n` nearest `fits` that divides both sides of `px` into whole pixels, as a
/// scale. Hyprland shows a warning on screen for any other. 1 when `fits` is `None` or no such
/// count lies within a quarter of it.
fn in_steps(fits: Option<f64>, px: (u32, u32), n: u32) -> f64 {
    let Some(fits) = fits else {
        return 1.0;
    };
    let step = f64::from(n);
    // Hyprland's own test, in its arithmetic: a side over the scale, compared as doubles.
    let whole = |count: u32| {
        let scale = f64::from(count) / step;
        (f64::from(px.0) / scale).fract() == 0.0 && (f64::from(px.1) / scale).fract() == 0.0
    };
    let near = (fits * step).round() as u32;
    (0..=n / 4)
        .flat_map(|off| [near.saturating_sub(off), near + off])
        .find(|count| *count > n && whole(*count))
        .map_or(1.0, |count| f64::from(count) / step)
}

// Each compositor's scale order, pinned as a table against `decide`.
#[cfg(test)]
#[path = "scale_tests.rs"]
mod scale_tests;

#[cfg(test)]
mod tests {
    use super::{in_steps, kwin_scale, last_for, Glass, Screen};
    use crate::fake::{in_child, logged, Call, FakeDisplay};
    use crate::{Compositor, DisplayKind, Mode};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    /// A compositor of its own that takes no scale says once per backend that the client's
    /// glass went unused. The display is still made, and handed the glass.
    #[test]
    fn a_compositor_that_takes_no_scale_is_said_once() {
        in_child(
            module_path!(),
            "a_compositor_that_takes_no_scale_is_said_once",
            &[],
            || {
                let mode = Mode {
                    width: 3840,
                    height: 2160,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                };
                let glass = Glass {
                    picture: Some((598, 336)),
                    monitor: None,
                };
                let mango = FakeDisplay::new("mango");
                let quit = || Arc::new(AtomicBool::new(false));
                let ((), said) = logged(|| {
                    for _ in 0..2 {
                        let out = crate::registry::acquire(
                            &mut mango.boxed(),
                            mode,
                            None,
                            glass,
                            quit(),
                            None,
                        );
                        drop(out.expect("acquire"));
                    }
                });
                assert_eq!(
                    said.matches("scale for the client's glass not set").count(),
                    1,
                    "{said}"
                );
                assert!(said.contains(r#"backend="mango""#), "{said}");
                assert!(mango.take_calls().contains(&Call::Create(mode)));
                assert_eq!(mango.glass(), Some(glass));

                let quiet = |kind, glass| logged(|| Screen::resolve(kind, mode, None, glass)).1;
                let umbriel = DisplayKind::Own(Compositor::Umbriel);
                assert!(
                    quiet(umbriel, Glass::default()).is_empty(),
                    "no glass, nothing unused"
                );
                assert!(!quiet(umbriel, glass).is_empty());
                for kind in [
                    DisplayKind::Own(Compositor::Gamescope),
                    DisplayKind::Mirror(Compositor::Mango),
                    DisplayKind::Own(Compositor::Kwin),
                ] {
                    assert!(quiet(kind, glass).is_empty(), "{kind:?} says nothing");
                }
            },
        );
    }

    /// `last` counts only on a lone output, before two outputs of ours were ever seen at once.
    #[test]
    fn the_last_scale_counts_only_while_kwin_shares_one_setup() {
        let l = Some(1.25);
        assert_eq!(last_for(Some(false), false, l), l);
        assert_eq!(last_for(Some(true), false, l), None);
        assert_eq!(last_for(None, false, l), None);
        assert_eq!(last_for(Some(false), true, l), None);
    }

    #[test]
    fn the_host_scales_only_a_kwin_output_it_or_kwin_scaled_last() {
        // (KWin's scale, the host's on this name, the host's last, what fits) → what to set.
        let h = Some(1.5);
        let cases = [
            ((1.0, None, None, Some(1.5)), Some(1.5)), // KWin's own 1: fit it
            ((1.5, h, h, Some(1.5)), None),            // the host's 1.5 came back
            ((1.5, h, h, Some(2.5)), Some(2.5)),       // another device on that output
            ((1.5, h, h, None), Some(1.0)),            // a device that states no size
            ((1.0, None, None, None), None),
            ((1.25, None, None, Some(1.5)), None), // set before the host scaled anything
            ((2.0, h, h, Some(1.5)), None),        // changed since the host's 1.5
            ((1.0, h, h, Some(1.5)), None),        // put back to 100 % by hand
            // KWin brought another output's scale back on this name.
            ((1.5, None, h, Some(2.5)), Some(2.5)),
            ((1.5, Some(2.5), h, Some(2.5)), Some(2.5)),
            ((2.0, None, h, Some(2.5)), None),
            // A new name beside a scaled one starts at KWin's own 1.
            ((1.0, None, h, Some(2.5)), Some(2.5)),
        ];
        for ((at, here, last, fits), want) in cases {
            assert_eq!(
                kwin_scale(at, here, last, fits),
                want,
                "{at} {here:?} {last:?} {fits:?}"
            );
        }
    }

    /// A fitted scale moves to the nearest 120th that divides the size, or 1 when none is near.
    #[test]
    fn a_fitted_scale_divides_the_mode_into_whole_pixels() {
        let at = |w, h, fits| in_steps(fits, (w, h), 120);
        assert_eq!(at(3840, 2160, None), 1.0);
        assert_eq!(at(3840, 2160, Some(1.5)), 1.5);
        assert_eq!(at(1920, 1080, Some(1.25)), 1.25);
        // 1.75 leaves 2194.29 pixels across: 200/120 is the nearest that does not.
        assert_eq!(at(3840, 2160, Some(1.75)), 200.0 / 120.0);
        // 1.5 leaves 1706.67 across 2560: 1.6 gives 1600x900.
        assert_eq!(at(2560, 1440, Some(1.5)), 1.6);
        // No clean scale within a quarter of 1.5: 1366 has too few divisors.
        assert_eq!(at(1366, 768, Some(1.5)), 1.0);
        // 250/120 divides 850 on paper, but 850 / (250.0 / 120.0) is 407.99999999999994.
        assert_eq!(at(850, 600, Some(2.25)), 2.0);
    }
}
