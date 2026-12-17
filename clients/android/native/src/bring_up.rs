//! Where a MediaCodec decoder's bring-up starts: the ladder of present backends and low-latency
//! keys it climbs ([`bring_up_rungs`]) and its label in the rung memory ([`ladder_label`]), and
//! the decoder Kotlin's pick names ([`ranked_for`]). No codec: `bring_up` in
//! `decode/async_loop.rs` climbs the ladder, and `DecodeOptions::decoder_for` in `decode/mod.rs`
//! takes the pick.

/// One bring-up rung: `(present backend, low-latency keys, output fence)`, as
/// [`bring_up_rungs`] lists them.
pub(crate) type Rung = (Option<bool>, Option<bool>, bool);

/// The decoder bring-up rungs, in order, as `(present backend, low-latency keys, output fence)`.
/// The backend is `Some(overlay)` for ASC with that reader-usage profile (see `AscSink::create`'s
/// `overlay` doc), `None` for the SurfaceView presenter. The keys are `Some(aggressive)` for that
/// key profile, `None` for no low-latency key at all. The fence is Qualcomm's output-fence keys,
/// whose acquire fence only the ASC reader reads. See `bring_up` for why these axes, and why in
/// this order.
///
/// `keys` is the first rung's: the low-latency toggle, or `None` on a box that decodes this
/// codec without any key ([`crate::codec_format::keyless`]), whose ladder then sheds backends
/// only. `fence`: the decoder is [`crate::codec_format::qti_fence_eligible`]. Only the first
/// overlay rung with aggressive keys sets it, so the next rung sheds the fence alone.
///
/// Consecutive duplicates are collapsed: the `present_backend` sysprop and `keys` may each
/// already have shed what a rung was going to shed, and re-running a configuration the codec
/// just refused buys nothing but another failed `start`. The first rung is always exactly what
/// the session asked for, so a device that works is never charged for this ladder.
pub(crate) fn bring_up_rungs(asc_wanted: bool, keys: Option<bool>, fence: bool) -> Vec<Rung> {
    let overlay = asc_wanted.then_some(true);
    let mut rungs = vec![
        (overlay, keys, fence && asc_wanted && keys == Some(true)),
        (overlay, keys, false),
        (asc_wanted.then_some(false), keys, false),
        (None, keys, false),
        (None, keys.map(|_| false), false),
        (None, None, false),
    ];
    rungs.dedup();
    rungs
}

/// The ladder as the rung memory keys it, so a rung is read back only on the ladder it was
/// learned on. Each rung is its backend (`o` overlay reader, `g` GPU-composited reader, `s`
/// SurfaceView), its keys (`a` aggressive, `p` plain, `n` none) and `f` for the output fence,
/// joined by `-`.
pub(crate) fn ladder_label(rungs: &[Rung]) -> String {
    let label = |&(backend, keys, fence): &Rung| {
        let backend = match backend {
            Some(true) => 'o',
            Some(false) => 'g',
            None => 's',
        };
        let keys = match keys {
            Some(true) => 'a',
            Some(false) => 'p',
            None => 'n',
        };
        let fence = if fence { "f" } else { "" };
        format!("{backend}{keys}{fence}")
    };
    rungs.iter().map(label).collect::<Vec<_>>().join("-")
}

/// Kotlin's pick `name`, ranked for `ranked`, when `mime` is that MIME; else the platform's
/// default, which low-latency mode off always takes.
pub(crate) fn ranked_for<'a>(name: Option<&'a str>, ranked: &str, mime: &str) -> Option<&'a str> {
    name.filter(|_| mime == ranked)
}

#[cfg(test)]
mod tests {
    use super::{bring_up_rungs, ladder_label, ranked_for};

    /// The ladder that turns a decoder which refuses to configure or start into a retry or two
    /// away from a picture. Order and de-duplication are the whole of its logic — everything else
    /// in the loop is MediaCodec I/O.
    #[test]
    fn rungs_shed_the_overlay_then_asc_then_the_keys_and_never_repeat_one() {
        // The default: shed the reader's COMPOSER_OVERLAY usage first (keeping ASC — the whole
        // point of the middle rung), then the `AImageReader` entirely, then the aggressive keys,
        // then every low-latency key.
        assert_eq!(
            bring_up_rungs(true, Some(true), false),
            [
                (Some(true), Some(true), false),
                (Some(false), Some(true), false),
                (None, Some(true), false),
                (None, Some(false), false),
                (None, None, false)
            ]
        );
        // `present_backend=surfaceview` already shed ASC — both ASC rungs collapse away.
        assert_eq!(
            bring_up_rungs(false, Some(true), false),
            [
                (None, Some(true), false),
                (None, Some(false), false),
                (None, None, false)
            ]
        );
        // Low-latency mode off ⇒ the keys are already the plain set; the aggressive rung collapses.
        assert_eq!(
            bring_up_rungs(true, Some(false), false),
            [
                (Some(true), Some(false), false),
                (Some(false), Some(false), false),
                (None, Some(false), false),
                (None, None, false)
            ]
        );
        // Only the keys left to shed: one retry, and no second `start` of the same thing.
        assert_eq!(
            bring_up_rungs(false, Some(false), false),
            [(None, Some(false), false), (None, None, false)]
        );
        // A box that takes no key sheds backends only, and has a label of its own.
        let keyless = bring_up_rungs(true, None, false);
        assert_eq!(
            keyless,
            [
                (Some(true), None, false),
                (Some(false), None, false),
                (None, None, false)
            ]
        );
        assert_eq!(ladder_label(&keyless), "on-gn-sn");
        assert_eq!(bring_up_rungs(false, None, false), [(None, None, false)]);

        for asc in [true, false] {
            for ll in [true, false] {
                for fence in [true, false] {
                    let rungs = bring_up_rungs(asc, Some(ll), fence);
                    // A device that works must pay nothing for this ladder: rung 0 is always
                    // exactly what the session asked for.
                    assert_eq!(rungs[0].0, asc.then_some(true));
                    assert_eq!(rungs[0].1, Some(ll));
                    // Every ladder ends at the most conservative configuration there is.
                    assert_eq!(*rungs.last().unwrap(), (None, None, false));
                    // Monotonic: a rung only ever sheds, never re-enables what an earlier one
                    // dropped (`Option<bool>`'s Ord: `None < Some(false) < Some(true)`), so the
                    // ladder always descends towards the conservative end.
                    assert!(rungs
                        .windows(2)
                        .all(|w| w[1].0 <= w[0].0 && w[1].1 <= w[0].1 && w[1].2 <= w[0].2));
                }
            }
        }
    }

    /// Qualcomm's output-fence keys go on the first rung alone, and only where the ASC overlay
    /// reader reads the acquire fence with the aggressive keys; the rung after it is the same
    /// reader without them, so a decoder that fails with them keeps the overlay.
    #[test]
    fn only_the_overlay_rung_with_aggressive_keys_takes_the_fence() {
        let fenced = bring_up_rungs(true, Some(true), true);
        assert_eq!(
            fenced[..2],
            [
                (Some(true), Some(true), true),
                (Some(true), Some(true), false)
            ]
        );
        assert_eq!(fenced.iter().filter(|r| r.2).count(), 1);
        assert_eq!(fenced[2..], bring_up_rungs(true, Some(true), false)[1..]);
        // No overlay reader, Low-latency mode off, or no keys: no fence on any rung.
        for (asc, keys) in [(false, Some(true)), (true, Some(false)), (true, None)] {
            assert_eq!(
                bring_up_rungs(asc, keys, true),
                bring_up_rungs(asc, keys, false),
                "{asc} {keys:?}"
            );
        }
    }

    #[test]
    fn each_ladder_has_its_own_label() {
        let labels = [(true, true), (false, true), (true, false), (false, false)]
            .map(|(asc, ll)| ladder_label(&bring_up_rungs(asc, Some(ll), false)));
        assert_eq!(
            labels,
            ["oa-ga-sa-sp-sn", "sa-sp-sn", "op-gp-sp-sn", "sp-sn"]
        );
        // A fenced ladder is another ladder: a rung learned without the fence never moves to it.
        assert_eq!(
            ladder_label(&bring_up_rungs(true, Some(true), true)),
            "oaf-oa-ga-sa-sp-sn"
        );
    }

    /// A codec the host moved to after the pick never gets a decoder ranked for another MIME.
    #[test]
    fn a_pick_names_only_the_mime_it_was_ranked_for() {
        let pick = Some("c2.qti.hevc.decoder.low_latency");
        assert_eq!(ranked_for(pick, "video/hevc", "video/hevc"), pick);
        assert_eq!(ranked_for(pick, "video/hevc", "video/avc"), None);
        assert_eq!(ranked_for(None, "video/hevc", "video/hevc"), None);
    }
}
