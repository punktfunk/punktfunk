//! What a side's stream asks of its host and plays: its size, its microphone and its sound's
//! lean. Pure rules every client with sides runs, the desktop's run loop and Apple's window
//! alike. Each is a row of a table test below.

use super::Rect;

/// A mode ask: its pixel size and the view it is shown at (`None` for the mode itself).
pub type SizeAsk = ((u32, u32), Option<(u32, u32)>);

/// The mode a `pw`×`ph` pixel window asks for at `render_scale`, and the view beside it:
/// `None` at 1x and below, which also clears a view asked for before.
pub fn window_mode(pw: u32, ph: u32, render_scale: f64, max_dim: u32) -> SizeAsk {
    use punktfunk_core::render_scale::{apply, view};
    (
        apply(pw, ph, render_scale, max_dim),
        view(pw, ph, render_scale, max_dim),
    )
}

/// The size and view a side's stream asks for while it shows in `part` pixels: the part, at
/// the render scale, while the window is split or the stream follows the window; the size it
/// streams at alone (`alone`) once the window is whole again after a split sized it. `None`:
/// the launch's own size stands, as with one side and no Match-window.
pub fn side_ask(
    split: bool,
    match_window: bool,
    split_sized: bool,
    part: (u32, u32),
    alone: (u32, u32),
    render_scale: f64,
    max_dim: u32,
) -> Option<SizeAsk> {
    match (split || match_window, split_sized) {
        (true, _) => Some(window_mode(part.0, part.1, render_scale, max_dim)),
        (false, true) => Some((alone, None)),
        (false, false) => None,
    }
}

/// Which side keeps the microphone, from each side's (open last pass, open now): the last
/// side whose microphone opened this pass. `None`: none opened, and every open one stays.
pub fn mic_taker(open: &[(bool, bool)]) -> Option<usize> {
    open.iter().rposition(|&(was, now)| now && !was)
}

/// How far a side's sound leans toward its half of a `width`-pixel window: the centre of
/// `part` from `-1.0` (the left edge) to `1.0` (the right). A side across the whole width,
/// as one side always is, leans none.
pub fn side_lean(part: Rect, width: u32) -> f32 {
    let centre = part.x as f32 + part.w as f32 / 2.0;
    (centre * 2.0 / width.max(1) as f32 - 1.0).clamp(-1.0, 1.0)
}

/// The left and right gains of a stereo `lean` ([`side_lean`]): the channel away from it
/// turns down, the near one stays whole.
pub fn lean_gains(lean: f32) -> [f32; 2] {
    [(1.0 - lean).min(1.0), (1.0 + lean).min(1.0)]
}

/// Turn down the channel away from `lean` ([`side_lean`]) in interleaved stereo. Any other
/// layout, and a lean of zero, play untouched.
pub fn lean_stereo(pcm: &mut [f32], channels: usize, lean: f32) {
    if channels != 2 || lean == 0.0 {
        return;
    }
    let gains = lean_gains(lean);
    for frame in pcm.chunks_exact_mut(2) {
        frame[0] *= gains[0];
        frame[1] *= gains[1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Above 1x a window asks for its pixels × the scale and names its own pixels as the
    /// view; at 1x and below it names none, which clears a view asked for before.
    #[test]
    fn a_match_window_ask_pairs_the_mode_with_its_view() {
        assert_eq!(
            window_mode(1600, 900, 2.0, 8192),
            ((3200, 1800), Some((1600, 900)))
        );
        assert_eq!(
            window_mode(1366, 768, 1.5, 8192),
            ((2048, 1152), Some((1366, 768)))
        );
        assert_eq!(window_mode(1600, 900, 1.0, 8192), ((1600, 900), None));
        assert_eq!(window_mode(1600, 900, 0.5, 8192), ((800, 450), None));
        // The codec wall leaves the mode no larger than the window: nothing to shrink.
        assert_eq!(window_mode(4096, 2304, 2.0, 4096), ((4096, 2304), None));
    }

    /// A side leans by where its centre sits; a side across the whole width (one side, or a
    /// top or bottom half) leans none.
    #[test]
    fn a_side_leans_toward_its_half() {
        let at = |x, w| Rect {
            x,
            y: 0,
            w,
            h: 1080,
        };
        assert_eq!(side_lean(at(0, 1920), 1920), 0.0, "one side");
        assert_eq!(side_lean(at(0, 960), 1920), -0.5, "left half");
        assert_eq!(side_lean(at(960, 960), 1920), 0.5, "right half");
    }

    /// A lean turns down only the far channel, and only in stereo.
    #[test]
    fn a_lean_turns_down_the_far_channel() {
        let mut pcm = [1.0f32, 1.0, 0.5, 0.5];
        lean_stereo(&mut pcm, 2, -0.5);
        assert_eq!(pcm, [1.0, 0.5, 0.5, 0.25], "leaning left");
        let mut pcm = [1.0f32, 1.0];
        lean_stereo(&mut pcm, 2, 1.0);
        assert_eq!(pcm, [0.0, 1.0], "all right");
        let mut pcm = [1.0f32; 6];
        lean_stereo(&mut pcm, 6, -1.0);
        assert_eq!(pcm, [1.0; 6], "surround plays untouched");
    }

    /// The side whose microphone opened last keeps it; with none opening, nothing changes.
    #[test]
    fn the_microphone_goes_to_the_side_that_opened_it_last() {
        type Row = (&'static str, &'static [(bool, bool)], Option<usize>);
        let rows: [Row; 5] = [
            ("nothing opens", &[(true, true), (false, false)], None),
            (
                "the second side opens",
                &[(true, true), (false, true)],
                Some(1),
            ),
            (
                "the first side opens",
                &[(false, true), (true, true)],
                Some(0),
            ),
            (
                "both open at once: the later side",
                &[(false, true), (false, true)],
                Some(1),
            ),
            (
                "a side closes its own",
                &[(true, false), (false, false)],
                None,
            ),
        ];
        for (name, open, want) in rows {
            assert_eq!(mic_taker(open), want, "{name}");
        }
    }

    /// A side's stream asks for its part while the window is split, and for the size it
    /// streams at alone once the window is whole again. One side without Match-window asks
    /// nothing, as before sides.
    #[test]
    fn a_side_asks_for_its_part_while_split() {
        let (part, alone) = ((960, 1080), (1920, 1080));
        // (split, match_window, split_sized) → ask
        let rows = [
            ("one side, launch size", (false, false, false), None),
            (
                "one side, Match-window",
                (false, true, false),
                Some(((960, 1080), None)),
            ),
            ("split", (true, false, false), Some(((960, 1080), None))),
            (
                "split again",
                (true, false, true),
                Some(((960, 1080), None)),
            ),
            (
                "whole again",
                (false, false, true),
                Some(((1920, 1080), None)),
            ),
            (
                "whole, Match-window",
                (false, true, true),
                Some(((960, 1080), None)),
            ),
        ];
        for (name, (split, mw, sized), want) in rows {
            assert_eq!(
                side_ask(split, mw, sized, part, alone, 1.0, 8192),
                want,
                "{name}"
            );
        }
        assert_eq!(
            side_ask(true, false, false, part, alone, 2.0, 8192),
            Some(((1920, 2160), Some((960, 1080)))),
            "the render scale holds for a side"
        );
    }
}
