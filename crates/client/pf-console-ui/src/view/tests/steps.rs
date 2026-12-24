//! A screen whose state takes the steps itself: between lines, and against an end.

use crate::glyphs::Hint;
use crate::screens::{Ctx, Focus, Outbox, ScreenState};
use crate::testbed::Testbed;
use crate::view::{prelude::*, Drawn, Hosted};
use pf_client_core::menu_nav::{MenuDir, MenuPulse};

/// Two lines of cells, 100 wide each. The lower one starts under the second cell of the upper one.
struct Lines;

enum Msg {
    Go(MenuDir),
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
fn View(name: &'static str) -> Element {
    let go = |e: Event<MenuDir>| {
        if matches!(e.data().as_ref(), MenuDir::Up | MenuDir::Down) {
            send(Msg::Go(*e.data()));
        }
    };
    rsx! {
        column {
            label: name,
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
        ViewProps { name: "Lines" }
    }
}

/// A step to another line lands on what stands under it. Before the first frame nothing stands
/// anywhere, and it lands where the state says.
#[test]
fn a_step_to_a_line_lands_nearest_across() {
    for (drawn, right, lands) in [(true, 2, "low 1"), (true, 0, "low 0"), (false, 2, "low 2")] {
        let mut bed = Testbed::new(Hosted::of(Lines), &[]);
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
    let mut bed = Testbed::new(Hosted::of(Lines), &[]);
    bed.settle();
    let home = bed.place("high 0");
    assert!(matches!(bed.go(MenuDir::Up), Some(MenuPulse::Boundary)));
    bed.frames(3);
    assert!(bed.place("high 0").top > home.top + 1.0);
    bed.settle();
    assert_eq!(bed.place("high 0"), home);
    assert_eq!(bed.focus().as_deref(), Some("high 0"));
}
