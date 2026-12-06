use super::*;

/// A client monitor: its frame in the client's points (y down) and its pixels per point.
#[derive(Clone, Copy, Debug)]
struct Monitor {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    density: f64,
}

fn mon(x: i32, y: i32, w: i32, h: i32, density: f64) -> Monitor {
    Monitor {
        x,
        y,
        w,
        h,
        density,
    }
}

/// The records a client sends for `mons` (screen 0 first), by the clients' own rule
/// (`MacScreen.offset`, `pf-presenter` `offset_px`): screen 0's pixels per point, near edges,
/// and a screen wholly left of or above screen 0 reaching back by its own mode.
fn asks(mons: &[Monitor]) -> Vec<ScreenAsk> {
    let o = mons[0];
    let mode = |m: &Monitor| {
        (
            (f64::from(m.w) * m.density).round() as u32,
            (f64::from(m.h) * m.density).round() as u32,
        )
    };
    let (w0, h0) = mode(&o);
    let sx = f64::from(w0) / f64::from(o.w);
    let sy = f64::from(h0) / f64::from(o.h);
    mons.iter()
        .enumerate()
        .map(|(i, m)| {
            let (w, h) = mode(m);
            let x = if m.x + m.w <= o.x {
                (f64::from(m.x + m.w - o.x) * sx).round() as i32 - w as i32
            } else {
                (f64::from(m.x - o.x) * sx).round() as i32
            };
            let y = if m.y + m.h <= o.y {
                (f64::from(m.y + m.h - o.y) * sy).round() as i32 - h as i32
            } else {
                (f64::from(m.y - o.y) * sy).round() as i32
            };
            ScreenAsk {
                index: i as u8,
                x,
                y,
                w,
                h,
                ..Default::default()
            }
        })
        .collect()
}

/// Each ask's mode at the host's `scales`, in desktop units.
fn extents(asks: &[ScreenAsk], scales: &[f64]) -> Vec<Option<(i32, i32)>> {
    asks.iter()
        .zip(scales)
        .map(|(a, s)| {
            Some((
                crate::layout::desktop_extent(a.w.into(), *s),
                crate::layout::desktop_extent(a.h.into(), *s),
            ))
        })
        .collect()
}

/// Screen 0 at the origin, every built screen to place.
fn spots(ext: &[Option<(i32, i32)>]) -> Vec<Spot> {
    let mut spots: Vec<Spot> = ext
        .iter()
        .map(|e| e.map_or(Spot::Unbuilt, |(w, h)| Spot::Size(w, h)))
        .collect();
    spots[0] = Spot::At(first_at(ext));
    spots
}

fn first_at(ext: &[Option<(i32, i32)>]) -> Rect {
    let (w, h) = ext[0].unwrap();
    Rect { x: 0, y: 0, w, h }
}

fn at(out: &[Option<Placement>]) -> Vec<(i32, i32)> {
    out.iter()
        .map(|p| p.map(|p| (p.x, p.y)).unwrap_or((i32::MIN, i32::MIN)))
        .collect()
}

/// A Mac with three monitors in a row: a 2560×1440, a 4K that looks like 2560×1440, a
/// MacBook Pro.
fn mixed_row() -> Vec<Monitor> {
    vec![
        mon(0, 0, 2560, 1440, 1.0),
        mon(2560, 0, 2560, 1440, 1.5),
        mon(5120, 0, 1512, 982, 2.0),
    ]
}

#[test]
fn a_mixed_row_sits_flush_at_any_host_scale() {
    let a = asks(&mixed_row());
    assert_eq!(
        a[1],
        ScreenAsk {
            index: 1,
            x: 2560,
            y: 0,
            w: 3840,
            h: 2160,
            ..Default::default()
        }
    );
    assert_eq!(
        a[2],
        ScreenAsk {
            index: 2,
            x: 5120,
            y: 0,
            w: 3024,
            h: 1964,
            ..Default::default()
        }
    );
    let ext = extents(&a, &[1.0, 1.0, 1.0]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(
        at(&out),
        [(0, 0), (2560, 0), (6400, 0)],
        "past the 4K, not inside it"
    );
    let ext = extents(&a, &[1.0, 1.5, 1.5]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(
        at(&out),
        [(0, 0), (2560, 0), (5120, 0)],
        "the scales set by hand"
    );
}

#[test]
fn screens_build_outward_whatever_order_the_client_lists_them_in() {
    let m = mixed_row();
    let listed = [m[0], m[2], m[1]];
    let a = asks(&listed);
    assert_eq!(
        screen_order(&a),
        [2, 1],
        "the 4K before the MacBook beyond it"
    );
    let ext = extents(&a, &[1.0, 1.0, 1.0]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (6400, 0), (2560, 0)]);
}

#[test]
fn screens_either_side_of_screen_0_meet_its_edges() {
    // Screen 0 is a 4K the host fits to 150 %; a 1x monitor left of it, a MacBook right.
    let m = [
        mon(0, 0, 2560, 1440, 1.5),
        mon(-2560, 0, 2560, 1440, 1.0),
        mon(2560, 0, 1512, 982, 2.0),
    ];
    let a = asks(&m);
    assert_eq!((a[1].x, a[2].x), (-2560, 3840));
    let ext = extents(&a, &[1.5, 1.0, 1.0]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (-2560, 0), (2560, 0)]);
    let ext = extents(&a, &[1.5, 1.5, 1.5]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (-1706, 0), (2560, 0)]);
}

#[test]
fn a_laptop_below_slides_along_screen_0_clear_of_a_taller_neighbour() {
    let m = [
        mon(0, 0, 2560, 1440, 1.0),
        mon(2560, 0, 2560, 1440, 1.5),
        mon(524, 1440, 1512, 982, 2.0),
    ];
    let a = asks(&m);
    let ext = extents(&a, &[1.0, 1.0, 1.0]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(
        at(&out),
        [(0, 0), (2560, 0), (-464, 1440)],
        "the 4K reaches down to 2160"
    );
    let ext = extents(&a, &[1.0, 1.5, 1.5]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(
        at(&out),
        [(0, 0), (2560, 0), (524, 1440)],
        "room where the client has it"
    );
}

#[test]
fn a_grid_and_a_stack_keep_their_rows_and_columns() {
    let grid = [
        mon(0, 0, 2560, 1440, 1.0),
        mon(2560, 0, 2560, 1440, 1.5),
        mon(0, 1440, 2560, 1440, 1.0),
        mon(2560, 1440, 2560, 1440, 1.5),
    ];
    let a = asks(&grid);
    let ext = extents(&a, &[1.0; 4]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (2560, 0), (0, 1440), (2560, 2160)]);

    let stack = [
        mon(0, 0, 2560, 1440, 1.0),
        mon(0, -1440, 2560, 1440, 1.5),
        mon(0, -2422, 1512, 982, 2.0),
    ];
    let a = asks(&stack);
    let ext = extents(&a, &[1.0; 3]);
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (0, -2160), (0, -4124)]);
}

/// A screen beside screen 0 lands where the conversion at screen 0's ratio puts it: two-screen
/// sessions keep the place they had.
#[test]
fn a_screen_beside_screen_0_keeps_the_plain_conversion() {
    for (other, scale) in [
        (mon(2560, 0, 1920, 1080, 1.0), 1.0),
        (mon(2560, 300, 1920, 1080, 1.0), 1.5),
        (mon(-1920, 200, 1920, 1080, 2.0), 1.25),
        (mon(400, 1440, 1512, 982, 2.0), 1.0),
        (mon(300, -1080, 1920, 1080, 1.0), 2.0),
    ] {
        let m = [mon(0, 0, 2560, 1440, 1.5), other];
        let a = asks(&m);
        let ext = extents(&a, &[1.5, scale]);
        let first = first_at(&ext);
        let out = place_screens(&a, &spots(&ext), &[]);
        let (w, h) = ext[1].unwrap();
        let ratio_x = f64::from(first.w) / f64::from(a[0].w);
        let ratio_y = f64::from(first.h) / f64::from(a[0].h);
        let axis = |d: i32, own: u32, desk_len: i32, ratio: f64| {
            if d + own as i32 <= 0 {
                ((f64::from(d) + f64::from(own)) * ratio + 1e-6).floor() as i32 - desk_len
            } else {
                (f64::from(d) * ratio + 1e-6).floor() as i32
            }
        };
        let want = (
            axis(a[1].x, a[1].w, w, ratio_x),
            axis(a[1].y, a[1].h, h, ratio_y),
        );
        assert_eq!(at(&out)[1], want, "{other:?} at {scale}");
    }
    // A gap the record shows closes: a screen out of the pointer's reach is no use.
    let m = [mon(0, 0, 2560, 1440, 1.5), mon(2700, 0, 1920, 1080, 1.0)];
    let a = asks(&m);
    let ext = extents(&a, &[1.5, 1.0]);
    assert_eq!(at(&place_screens(&a, &spots(&ext), &[]))[1], (2560, 0));
}

#[test]
fn lit_monitors_and_unbuilt_screens_never_overlap() {
    let a = asks(&mixed_row());
    let mut ext = extents(&a, &[1.0, 1.0, 1.0]);
    // The 4K is not built yet: the MacBook takes the client's spot at screen 0's ratio.
    ext[1] = None;
    let out = place_screens(&a, &spots(&ext), &[]);
    assert_eq!(at(&out)[1], (i32::MIN, i32::MIN));
    assert_eq!(at(&out)[2], (5120, 0));
    // Built later, the 4K lands clear of the MacBook placed before it.
    let full = extents(&a, &[1.0, 1.0, 1.0]);
    let ((mw, mh), (kw, kh)) = (full[2].unwrap(), full[1].unwrap());
    let mut later = full.clone();
    later[2] = None;
    let mac = Rect {
        x: 5120,
        y: 0,
        w: mw,
        h: mh,
    };
    let (x, y) = at(&place_screens(&a, &spots(&later), &[mac]))[1];
    assert!(x + kw <= mac.x || x >= mac.x + mw || y + kh <= mac.y || y >= mac.y + mh);
    // A lit monitor where the 4K would go: it slides past.
    let ext = extents(&a, &[1.0, 1.0, 1.0]);
    let lit = Rect {
        x: 2560,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let out = place_screens(&a, &spots(&ext), &[lit]);
    assert_eq!(at(&out)[1], (2560, 1080));
}

/// A small deterministic generator: no extra dev-dependency for one sweep.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[(self.next() % of.len() as u64) as usize]
    }
}

/// Whether the host reads which edge every record gives as the client sent it. A screen less
/// dense than screen 0 far to its left (above) sends a left (top) edge that reads as reaching
/// back.
fn reads_as_sent(mons: &[Monitor], a: &[ScreenAsk]) -> bool {
    let o = mons[0];
    (mons.iter().zip(a)).all(|(m, s)| Wire::sent(s, &a[0]) == (m.x + m.w > o.x, m.y + m.h > o.y))
}

/// Whether every screen meets another within a unit: none is left where the pointer cannot go.
fn all_touch(rects: &[Rect]) -> bool {
    let meet = |i: usize, j: usize| {
        let (dx, dy) = reach(rects[i], rects[j]);
        dx.abs() <= 1 && dy.abs() <= 1
    };
    (0..rects.len()).all(|i| rects.len() == 1 || (0..rects.len()).any(|j| j != i && meet(i, j)))
}

/// Each screen's true size in screen 0's pixels over its own mode, as the client knows it.
fn true_factors(mons: &[Monitor], a: &[ScreenAsk]) -> Vec<f64> {
    let sx = f64::from(a[0].w) / f64::from(mons[0].w);
    mons.iter()
        .zip(a)
        .map(|(m, s)| f64::from(m.w) * sx / f64::from(s.w))
        .collect()
}

/// Rects for `out`; a built screen left out fails the test.
fn rects_of(out: &[Option<Placement>], ext: &[Option<(i32, i32)>]) -> Vec<Rect> {
    out.iter()
        .zip(ext)
        .map(|(p, e)| {
            let (p, (w, h)) = (p.unwrap(), e.unwrap());
            Rect {
                x: p.x,
                y: p.y,
                w,
                h,
            }
        })
        .collect()
}

/// Whether every two screens that touch on the client keep their order on the desktop.
fn keeps_order(mons: &[Monitor], rects: &[Rect]) -> bool {
    let n = mons.len();
    (0..n).all(|i| {
        (i + 1..n).all(|j| {
            let (p, c, ri, rj) = (mons[i], mons[j], rects[i], rects[j]);
            let shared_y = p.y.max(c.y) < (p.y + p.h).min(c.y + c.h);
            let shared_x = p.x.max(c.x) < (p.x + p.w).min(c.x + c.w);
            let crossed = (shared_y && p.x + p.w == c.x && ri.x + ri.w > rj.x + 1)
                || (shared_y && c.x + c.w == p.x && rj.x + rj.w > ri.x + 1)
                || (shared_x && p.y + p.h == c.y && ri.y + ri.h > rj.y + 1)
                || (shared_x && c.y + c.h == p.y && rj.y + rj.h > ri.y + 1);
            !crossed
        })
    })
}

/// Random client arrangements of touching monitors at mixed densities. No two screens ever
/// overlap, and every screen touches another. Shown at scales that follow the client's
/// densities, and with each screen's true size, two that touch on the client keep their order.
/// At any other scales, or with sizes inferred from the records, they nearly always do.
#[test]
fn random_arrangements_never_overlap_and_keep_touching_order() {
    let sizes = [
        (2560, 1440),
        (1920, 1080),
        (1512, 982),
        (1440, 900),
        (1080, 1920),
    ];
    let densities = [1.0, 1.5, 2.0];
    let scales = [1.0, 1.25, 1.5, 2.0];
    let mut rng = Rng(0x2804);
    let mut unreadable = 0;
    // Out of order: [following, mixed] scales × [true, inferred] sizes.
    let mut off = [[0usize; 2]; 2];
    let mut apart = [[0usize; 2]; 2];
    let rounds = 2000;
    for round in 0..rounds {
        let n = 2 + (rng.next() % 4) as usize;
        let (w, h) = rng.pick(&sizes);
        let mut mons = vec![mon(0, 0, w, h, rng.pick(&densities))];
        while mons.len() < n {
            let p = mons[(rng.next() % mons.len() as u64) as usize];
            let (w, h) = rng.pick(&sizes);
            let slide =
                |len: i32, own: i32, r: u64| -(own - 1) + (r % (len + own - 1) as u64) as i32;
            let r = rng.next();
            let (x, y) = match rng.next() % 4 {
                0 => (p.x + p.w, p.y + slide(p.h, h, r)),
                1 => (p.x - w, p.y + slide(p.h, h, r)),
                2 => (p.x + slide(p.w, w, r), p.y + p.h),
                _ => (p.x + slide(p.w, w, r), p.y - h),
            };
            let c = mon(x, y, w, h, rng.pick(&densities));
            let hits = mons
                .iter()
                .any(|m| m.x < c.x + c.w && c.x < m.x + m.w && m.y < c.y + c.h && c.y < m.y + m.h);
            if !hits {
                mons.push(c);
            }
        }
        let a = asks(&mons);
        let truth = true_factors(&mons, &a);
        let readable = reads_as_sent(&mons, &a);
        unreadable += usize::from(!readable);
        let base = rng.pick(&scales);
        let following: Vec<f64> = mons
            .iter()
            .map(|m| base * m.density / mons[0].density)
            .collect();
        let mixed: Vec<f64> = (0..n).map(|_| rng.pick(&scales)).collect();
        for (k, scale) in [following, mixed].iter().enumerate() {
            let ext = extents(&a, scale);
            let sized = rects_of(&place_sized(&a, &truth, &spots(&ext), &[]), &ext);
            let inferred = rects_of(&place_screens(&a, &spots(&ext), &[]), &ext);
            for (m, rects) in [sized, inferred].iter().enumerate() {
                for i in 0..n {
                    for j in i + 1..n {
                        assert!(
                            !clash(rects[i], rects[j]),
                            "round {round}: {mons:?} → {rects:?}"
                        );
                    }
                }
                if !readable {
                    continue;
                }
                let touching = all_touch(rects);
                assert!(
                    touching || (k, m) != (0, 0),
                    "round {round}: {mons:?} at {scale:?} → {rects:?}"
                );
                apart[k][m] += usize::from(!touching);
                let kept = keeps_order(&mons, rects);
                assert!(
                    kept || (k, m) != (0, 0),
                    "round {round}: {mons:?} at {scale:?} → {rects:?}"
                );
                off[k][m] += usize::from(!kept);
            }
        }
    }
    println!("{unreadable} unreadable; of {rounds}, out of order {off:?}, apart {apart:?}");
    assert!(
        unreadable * 10 < rounds,
        "{unreadable} of {rounds} arrangements unreadable"
    );
    for (k, row) in off.iter().enumerate() {
        for (m, n) in row.iter().enumerate() {
            assert!(
                n * 20 < rounds,
                "{n} of {rounds} out of order at scales {k}, sizes {m}"
            );
            let gaps = apart[k][m];
            assert!(
                gaps * 100 < rounds,
                "{gaps} of {rounds} apart at scales {k}, sizes {m}"
            );
        }
    }
}

/// A row above screen 0 gives each screen's bottom edge: the screens sit on it, whatever size
/// the host infers for the last one.
#[test]
fn a_row_above_screen_0_sits_on_its_bottom_edge() {
    // The 4K above the 2560×1440, the MacBook right of the 4K.
    let m = [
        mon(0, 0, 2560, 1440, 1.0),
        mon(0, -1440, 2560, 1440, 1.5),
        mon(2560, -982, 1512, 982, 2.0),
    ];
    let a = asks(&m);
    for (scales, want) in [
        ([1.0, 1.0, 1.0], [(0, 0), (0, -2160), (3840, -1964)]),
        ([1.0, 1.5, 1.5], [(0, 0), (0, -1440), (2560, -1309)]),
    ] {
        let ext = extents(&a, &scales);
        assert_eq!(
            at(&place_screens(&a, &spots(&ext), &[])),
            want,
            "{scales:?}"
        );
    }
    // Two monitors side by side above a MacBook shown at 200 %.
    let m = [
        mon(0, 0, 1512, 982, 2.0),
        mon(-1048, -1440, 2560, 1440, 1.0),
        mon(1512, -1080, 1920, 1080, 1.0),
    ];
    let a = asks(&m);
    let ext = extents(&a, &[2.0, 1.0, 1.0]);
    assert_eq!(
        at(&place_screens(&a, &spots(&ext), &[])),
        [(0, 0), (-1048, -1440), (1512, -1080)]
    );
}

fn shown(rect: (i32, i32, i32, i32), fp: u8, beside: Option<(u8, u8, &[ScreenAsk])>) -> Shown<'_> {
    let (x, y, w, h) = rect;
    Shown {
        rect: Rect { x, y, w, h },
        fp: Some([fp; 32]),
        pinned: false,
        beside: beside.map(|(anchor, index, asks)| Beside {
            anchor: Some([anchor; 32]),
            index,
            asks,
        }),
    }
}

/// Windows' group: each display at its mode, the layout's row as the start. The client's
/// screens leave the row for their own places; another device's display keeps its spot.
#[test]
fn a_group_sits_beside_its_first_screen_clear_of_another_device() {
    let m = mixed_row();
    let listed = [m[0], m[2], m[1]];
    let a = asks(&listed);
    let row = [
        shown((0, 0, 2560, 1440), 1, None),
        shown((2560, 0, 3024, 1964), 7, Some((1, 1, &a))),
        shown((5584, 0, 3840, 2160), 8, Some((1, 2, &a))),
        shown((9424, 0, 1920, 1080), 2, None),
    ];
    let out = place_groups(&row);
    let at: Vec<Option<(i32, i32)>> = out.iter().map(|p| p.map(|p| (p.x, p.y))).collect();
    assert_eq!(at, [None, Some((6400, 0)), Some((2560, 0)), None]);
    // The other device's display sits in the 4K's way: the 4K slides down its edge, clear of it.
    let crowded = [
        shown((0, 0, 2560, 1440), 1, None),
        shown((2560, 0, 1920, 1080), 2, None),
        shown((4480, 0, 3840, 2160), 8, Some((1, 2, &a))),
    ];
    let out = place_groups(&crowded);
    assert_eq!(out[2].map(|p| (p.x, p.y)), Some((2560, 1080)));
}

/// A further screen the console pins stays at its pin; the rest of its group still moves.
#[test]
fn a_pinned_further_screen_stays_at_its_pin() {
    let m = mixed_row();
    let a = asks(&[m[0], m[2], m[1]]);
    let row = [
        shown((0, 0, 2560, 1440), 1, None),
        Shown {
            pinned: true,
            ..shown((-3024, 500, 3024, 1964), 7, Some((1, 1, &a)))
        },
        shown((5584, 0, 3840, 2160), 8, Some((1, 2, &a))),
    ];
    let at: Vec<_> = place_groups(&row)
        .iter()
        .map(|p| p.map(|p| (p.x, p.y)))
        .collect();
    assert_eq!(at, [None, None, Some((2560, 0))]);
}

#[test]
fn a_group_without_its_first_screen_stays_where_the_layout_put_it() {
    let a = asks(&mixed_row());
    let row = [
        shown((0, 0, 1920, 1080), 2, None),
        shown((1920, 0, 3840, 2160), 7, Some((1, 1, &a))),
    ];
    assert_eq!(place_groups(&row).iter().flatten().count(), 0);
    // A record the list no longer names stays put too.
    let gone = [
        shown((0, 0, 2560, 1440), 1, None),
        shown((2560, 0, 3840, 2160), 7, Some((1, 5, &a))),
    ];
    assert_eq!(place_groups(&gone).iter().flatten().count(), 0);
}

#[test]
fn absurd_numbers_never_reach_past_the_desktop() {
    let mut a = asks(&mixed_row());
    a[1].x = i32::MIN;
    a[2].y = i32::MAX;
    let row = [
        shown((0, 0, 2560, 1440), 1, None),
        shown((2560, 0, 3840, 2160), 7, Some((1, 1, &a))),
        shown((6400, 0, 3024, 1964), 8, Some((1, 2, &a))),
    ];
    let out = place_groups(&row);
    for p in out.iter().flatten() {
        assert!(
            p.x.unsigned_abs() < 1 << 27 && p.y.unsigned_abs() < 1 << 27,
            "{p:?}"
        );
    }
    let wide = [
        shown((i32::MAX - 10, 0, 2560, 1440), 1, None),
        shown((0, 0, 3840, 2160), 7, Some((1, 1, &a))),
    ];
    assert_eq!(place_groups(&wide), [None, None]);
}

/// With areas, each screen goes where its area puts it, whatever its record says: these
/// records alone would stack all three.
#[test]
fn an_area_places_a_screen_whatever_its_record_says() {
    let area = |x, y, w, h| Some(Rect { x, y, w, h });
    let asks = [
        ScreenAsk {
            index: 0,
            w: 2560,
            h: 1440,
            ..Default::default()
        },
        ScreenAsk {
            index: 1,
            w: 3840,
            h: 2160,
            area: area(-2560, 0, 2560, 1440),
            ..Default::default()
        },
        ScreenAsk {
            index: 2,
            w: 3024,
            h: 1964,
            area: area(0, 1440, 1512, 982),
            ..Default::default()
        },
    ];
    let ext = extents(&asks, &[1.0, 1.5, 2.0]);
    let out = place_screens(&asks, &spots(&ext), &[]);
    assert_eq!(at(&out), [(0, 0), (-2560, 0), (0, 1440)]);
}

/// An area no desktop can hold is left out: the record places the screen as before.
#[test]
fn an_area_out_of_bounds_falls_back_to_the_record() {
    let mut a = asks(&mixed_row());
    let ext = extents(&a, &[1.0, 1.5, 1.5]);
    let plain = at(&place_screens(&a, &spots(&ext), &[]));
    a[1].area = Some(Rect {
        x: i32::MIN,
        y: 0,
        w: 2560,
        h: 1440,
    });
    a[2].area = Some(Rect {
        x: 1 << 30,
        y: 0,
        w: 1512,
        h: 982,
    });
    assert_eq!(at(&place_screens(&a, &spots(&ext), &[])), plain);
    a[2].area = Some(Rect {
        x: 5120,
        y: 0,
        w: 0,
        h: 982,
    });
    assert_eq!(at(&place_screens(&a, &spots(&ext), &[])), plain);
}
