//! Client render-scale: ask the host for `chosen resolution × scale` as a
//! [`Mode`](crate::Mode). Above 1x the client also names its [`view`], the chosen
//! resolution, and the host scales the picture down to it before encoding; a host
//! that does not read the view sends the mode, and the presenter downscales. Below
//! 1x the presenter upscales. A mirrored head larger than the client is fitted by
//! the host too: [`fit_inside`] sizes the encoder.
//!
//! Multiply, keep the aspect ratio, even-floor (host `validate_dimensions`
//! rejects odd sizes), clamp to the codec per-axis ceiling so a connect cannot
//! request a size the encoder will refuse. The Swift and Kotlin twins run
//! `clients/shared/render-scale-vectors.json`; change the rule there first.

/// Under-render floor; presenter upscales.
pub const MIN_SCALE: f64 = 0.5;
/// Supersample cap; still clamped per axis by [`max_dimension`].
pub const MAX_SCALE: f64 = 4.0;

/// Picker stops; `1.0` is Native. Shared so every client's list matches.
pub const PRESETS: [f64; 9] = [0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];

/// Per-axis encoder ceiling for a client `codec` string: the
/// [`Codec::max_dimension`](crate::quic::Codec::max_dimension) of the codec it names, by its
/// name or another name of it. Any other string (`"auto"` included) is 8192.
pub fn max_dimension(codec: &str) -> u32 {
    crate::quic::Codec::from_name(codec).map_or(8192, |c| c.max_dimension())
}

/// NaN or `<= 0` becomes `1.0` (Native); otherwise clamp to
/// `[MIN_SCALE, MAX_SCALE]`.
pub fn sanitize(raw: f64) -> f64 {
    if raw.is_nan() || raw <= 0.0 {
        return 1.0;
    }
    raw.clamp(MIN_SCALE, MAX_SCALE)
}

/// A typed percent as a scale, [`sanitize`]d. A percent, because an on-screen digit pad
/// has no decimal point, and whole percents keep every client storing the same hundredths.
pub fn from_percent(percent: u32) -> f64 {
    sanitize(f64::from(percent) / 100.0)
}

/// The whole percent a stored scale reads as.
pub fn percent(scale: f64) -> u32 {
    (sanitize(scale) * 100.0).round() as u32
}

/// Which of [`PRESETS`] a stored scale is; `None` for a typed one. Compared in hundredths: a
/// client that stores a float reads `0.67` back as `0.6700000167`.
pub fn preset_index(scale: f64) -> Option<usize> {
    PRESETS.iter().position(|p| (p - scale).abs() < 0.005)
}

/// Scale a base size: keep aspect, even-floor, uniform-clamp so neither axis
/// exceeds `max_dim`. Each axis floors at 320×200, the clients' own minimum mode.
pub fn apply(base_w: u32, base_h: u32, scale: f64, max_dim: u32) -> (u32, u32) {
    let scale = sanitize(scale);
    let mut w = base_w.max(1) as f64 * scale;
    let mut h = base_h.max(1) as f64 * scale;
    let cap = max_dim as f64;
    let over = (w / cap).max(h / cap);
    if over > 1.0 {
        w /= over;
        h /= over;
    }
    (even_floor(w, 320), even_floor(h, 200))
}

/// The size the picture is shown at, for the host to encode instead of the mode [`apply`]
/// asks for: the base at 1x. `None` at or below 1x, or when the codec clamp leaves the mode
/// no larger than the view.
pub fn view(base_w: u32, base_h: u32, scale: f64, max_dim: u32) -> Option<(u32, u32)> {
    let view = apply(base_w, base_h, 1.0, max_dim);
    (sanitize(scale) > 1.0 && view != apply(base_w, base_h, scale, max_dim)).then_some(view)
}

/// Shrink `w`×`h` to fit inside `max_w`×`max_h`: keep aspect, even-floor, never
/// grow. Integer maths, so the binding axis lands on the box exactly. Not
/// [`apply`]: its `sanitize` floors the scale at [`MIN_SCALE`], and a 4K head
/// into an 800p client needs a third.
pub fn fit_inside(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w <= max_w && h <= max_h {
        return (w, h);
    }
    let (w, h, max_w, max_h) = (
        u64::from(w),
        u64::from(h),
        u64::from(max_w),
        u64::from(max_h),
    );
    let (fw, fh) = if w * max_h >= h * max_w {
        (max_w, h * max_w / w.max(1))
    } else {
        (w * max_h / h.max(1), max_h)
    };
    (even_floor(fw as f64, 320), even_floor(fh as f64, 200))
}

fn even_floor(value: f64, minimum: u32) -> u32 {
    let v = (value.floor() as i64).max(minimum as i64).max(0) as u32;
    v / 2 * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another name for a codec takes that codec's ceiling. Not in the shared vectors: the Swift
    /// and Kotlin twins know only the names their pickers store.
    #[test]
    fn another_name_takes_its_codec_ceiling() {
        assert_eq!(max_dimension("avc"), 4096);
        assert_eq!(max_dimension("h265"), 8192);
    }

    /// The cross-language contract; Swift, Kotlin and pf-encode-core read the same file.
    #[test]
    fn shared_vectors() {
        let raw = include_str!("../../../../clients/shared/render-scale-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        // JSON has no NaN; the file writes it as null.
        let num = |v: &serde_json::Value| v.as_f64().unwrap_or(f64::NAN);
        for row in file["max_dimension"].as_array().expect("max_dimension") {
            let codec = row["codec"].as_str().unwrap();
            assert_eq!(
                max_dimension(codec) as u64,
                row["max"].as_u64().unwrap(),
                "{codec}"
            );
        }
        for row in file["sanitize"].as_array().expect("sanitize") {
            assert_eq!(sanitize(num(&row["raw"])), num(&row["want"]), "{row}");
        }
        for row in file["percent"].as_array().expect("percent") {
            let typed = row["typed"].as_u64().unwrap() as u32;
            let want = num(&row["want"]);
            assert_eq!(from_percent(typed), want, "{row}");
            assert_eq!(
                u64::from(percent(want)),
                row["reads"].as_u64().unwrap(),
                "{row}"
            );
        }
        for row in file["preset"].as_array().expect("preset") {
            let index = row["index"].as_u64().map(|i| i as usize);
            assert_eq!(preset_index(num(&row["scale"])), index, "{row}");
        }
        let cases = file["apply"].as_array().expect("apply");
        assert!(
            cases.len() >= 12,
            "the vector file is the contract; keep it rich"
        );
        for case in cases {
            let pair = |k: &str| {
                let a = case[k].as_array().unwrap();
                (a[0].as_u64().unwrap() as u32, a[1].as_u64().unwrap() as u32)
            };
            let (w, h) = pair("base");
            let cap = max_dimension(case["codec"].as_str().unwrap());
            let got = apply(w, h, num(&case["scale"]), cap);
            assert_eq!(got, pair("want"), "{}", case["name"]);
        }
        for row in file["view"].as_array().expect("view") {
            let base = row["base"].as_array().unwrap();
            let max = row["max"].as_u64().unwrap() as u32;
            let got = view(
                base[0].as_u64().unwrap() as u32,
                base[1].as_u64().unwrap() as u32,
                num(&row["scale"]),
                max,
            );
            let want = row["want"]
                .as_array()
                .map(|a| (a[0].as_u64().unwrap() as u32, a[1].as_u64().unwrap() as u32));
            assert_eq!(got, want, "{row}");
        }
    }

    #[test]
    fn fit_inside_shrinks_a_4k_head_to_an_800p_client() {
        assert_eq!(fit_inside(3840, 2160, 1280, 800), (1280, 720));
    }

    #[test]
    fn fit_inside_leaves_a_matching_panel_alone() {
        assert_eq!(fit_inside(1920, 1080, 1920, 1080), (1920, 1080));
    }

    #[test]
    fn fit_inside_never_upscales() {
        assert_eq!(fit_inside(1280, 800, 3840, 2160), (1280, 800));
    }

    #[test]
    fn fit_inside_is_even_on_the_free_axis() {
        assert_eq!(fit_inside(3440, 1440, 1280, 800), (1280, 534));
        assert_eq!(fit_inside(2160, 3840, 1280, 800), (450, 800));
    }
}
