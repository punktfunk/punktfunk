//! A screen whose state takes the steps itself: between lines, against an end, and as time goes by.

use crate::glyphs::Hint;
use crate::render::Tree;
use crate::screens::{Ctx, Focus, Outbox, ScreenState};
use crate::testbed::Testbed;
use crate::view::{prelude::*, Drawn, Hosted};
use pf_client_core::menu_nav::{MenuDir, MenuPulse};

/// Two lines of cells, 100 wide each. The lower one starts under the second cell of the upper one.
#[derive(Default)]
struct Lines {
    /// The cell that a frame saw last at the start of the lower line.
    seen: Option<f64>,
}

enum Msg {
    Go(MenuDir),
    Seen(f64),
}

impl ScreenState for Lines {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Go(MenuDir::Down) => {
                let of = (0..3).map(|i| format!("low {i}")).collect();
                let or = "low 2".into();
                fx.focus = Some(Focus::Nearest { of, or });
                Some(MenuPulse::Move)
            }
            Msg::Go(dir) => {
                fx.focus = Some(Focus::Refused(dir));
                Some(MenuPulse::Boundary)
            }
            Msg::Seen(at) => {
                self.seen = Some(at);
                None
            }
        }
    }

    fn title(&self) -> String {
        "Lines".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn View(seen: bool) -> Element {
    let go = |e: Event<MenuDir>| {
        if matches!(e.data().as_ref(), MenuDir::Up | MenuDir::Down) {
            send(Msg::Go(*e.data()));
        }
    };
    rsx! {
        column {
            label: "{seen}",
            recoil: Recoil::Whole(Axis::Vertical),
            onmove: go,
            row {
                for i in 0..4 {
                    column { key: "{i}", id: "high {i}", focusable: 4.0, width: 100, height: 50 }
                }
            }
            row {
                column { width: 100 }
                for i in 0..3 {
                    column { key: "{i}", id: "low {i}", focusable: 4.0, width: 100, height: 50 }
                }
            }
        }
    }
}

impl Drawn for Lines {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        ViewProps {
            seen: self.seen.is_some(),
        }
    }

    fn on_frame(&self, k: f64, tree: &Tree) -> Option<Msg> {
        let shows = tree.shows().any(|id| id == "low 0");
        (self.seen.is_none() && shows).then_some(Msg::Seen(k))
    }
}

/// A step to another line lands on what stands under it. Before the first frame nothing stands
/// anywhere, and it lands where the state says.
#[test]
fn a_step_to_a_line_lands_nearest_across() {
    for (drawn, right, lands) in [(true, 2, "low 1"), (true, 0, "low 0"), (false, 2, "low 2")] {
        let mut bed = Testbed::new(Hosted::of(Lines::default()), &[]);
        bed.frames(usize::from(drawn));
        for _ in 0..right {
            bed.go(MenuDir::Right);
        }
        assert!(matches!(bed.go(MenuDir::Down), Some(MenuPulse::Move)));
        assert_eq!(bed.focus().as_deref(), Some(lands), "{right} to the right");
    }
}

/// Focus stays, and what holds it is pushed away and comes home.
#[test]
fn a_refused_step_recoils() {
    let mut bed = Testbed::new(Hosted::of(Lines::default()), &[]);
    bed.settle();
    let home = bed.place("high 0");
    assert!(matches!(bed.go(MenuDir::Up), Some(MenuPulse::Boundary)));
    bed.frames(3);
    assert!(bed.place("high 0").top > home.top + 1.0);
    bed.settle();
    assert_eq!(bed.place("high 0"), home);
    assert_eq!(bed.focus().as_deref(), Some("high 0"));
}

/// The state hears of a frame before it is drawn, with what the one before it showed.
#[test]
fn a_state_hears_of_a_frame() {
    let mut bed = Testbed::new(Hosted::of(Lines::default()), &[]);
    bed.k = 1.25;
    bed.frames(1);
    assert_eq!(bed.screen.seen, None, "nothing had been drawn");
    bed.frames(1);
    assert_eq!(bed.screen.seen, Some(1.25));
}
