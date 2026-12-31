//! The text engine: [`Fonts`], which holds embedded Geist, the faces that draw what Geist
//! lacks and a paragraph cache; [`W`], the four weights; and [`Styled`], the fonts at one text
//! style and scale, which is what a screen draws with. Holds no colour of its own and no
//! screen's layout; callers pass both.

use super::paint::fill;
#[cfg(test)]
use super::tokens::pitch;
use super::tokens::{Type, HALF_CAP};
use anyhow::{anyhow, Result};
use skia_safe::textlayout::{
    FontCollection, Paragraph, ParagraphBuilder, ParagraphStyle, TextAlign, TextStyle,
    TypefaceFontProvider,
};
use skia_safe::{
    Canvas, Color4f, Data, Font, FontMgr, FontStyle, GlyphId, Paint, Point, Typeface, Unichar,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap};

/// Geist weights, matching the Apple client's `.geist(size, weight)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum W {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

/// Embedded Geist, the faces that draw what it lacks, and a paragraph collection over both.
/// Geist has Latin and Cyrillic only; a title or a host name can be Han, kana or Hangul.
pub struct Fonts {
    regular: Typeface,
    medium: Typeface,
    semibold: Typeface,
    bold: Typeface,
    collection: FontCollection,
    /// The collection's asset manager, kept to register faces added later.
    provider: TypefaceFontProvider,
    /// Makes every face from bytes. Production shares it with the system fallback: each
    /// system manager is a whole fontconfig load on Linux.
    mgr: FontMgr,
    /// The host's own faces ([`build_fonts_with`], [`Fonts::add_fallback`]), tried before
    /// the system's.
    extra: Vec<Typeface>,
    /// A paragraph's families: Geist, then [`Self::extra`] under their aliases.
    families: Vec<String>,
    fallback: RefCell<Fallback>,
    /// Chars no face had, since [`Fonts::take_missing`] last ran.
    missing: RefCell<BTreeSet<char>>,
    /// Shaped paragraphs keyed by [`ParaKey`]. Position is not in the key (`paint`
    /// takes it) so a scrolling shelf reuses the same layout. `RefCell`: every draw
    /// path is `&self` and the shell is one render thread.
    paragraphs: RefCell<HashMap<ParaKey, Cached>>,
    /// [`Fonts::digits`] of each weight, found at the first use.
    digits: [OnceCell<[GlyphId; 10]>; 4],
    /// Liveness clock, bumped by [`Fonts::begin_frame`].
    frame: Cell<u64>,
    /// What is drawn now goes into a layer ([`Fonts::in_layer`]).
    layer: Cell<bool>,
    /// Where the letters of that go. `Own` but for a name that turns into another weight.
    letters: RefCell<Letters>,
}

/// Faces found for chars Geist lacks, under one UI language: the language picks among the
/// Han faces, so a change empties it.
#[derive(Default)]
struct Fallback {
    lang: &'static str,
    /// By char and weight; `None` when no face has the char.
    chars: HashMap<(char, W), Option<Typeface>>,
    /// The last system face found per 256-codepoint page and weight, tried before asking the
    /// system again. A page is one script's neighbourhood: kana never borrows a Hangul face.
    pages: HashMap<(u32, W), Typeface>,
}

/// The language hint a font manager reads. Android's fallback list (Android 15) tags Chinese by
/// script, fontconfig (2.18) by region; each spelling picks the other's wrong Han face.
fn font_lang(lang: &'static str) -> &'static str {
    const CHINESE: [(&str, &str); 3] = [
        ("zh-Hans", "zh-CN"),
        ("zh-Hant", "zh-TW"),
        ("zh-Hant", "zh-HK"),
    ];
    let android = cfg!(target_os = "android");
    for (script, region) in CHINESE {
        let (from, to) = if android {
            (region, script)
        } else {
            (script, region)
        };
        if lang.eq_ignore_ascii_case(from) {
            return to;
        }
    }
    lang
}

/// Whether `face` has a glyph for `c`.
fn has(face: &Typeface, c: char) -> bool {
    face.unichar_to_glyph(c as Unichar) != 0
}

/// Whether `face` has every char of `text`: one lookup for a line of up to 64 chars. A call
/// per char costs more than the `measure_str` it guards.
fn covers(face: &Typeface, text: &str) -> bool {
    let mut glyphs = [0; 64];
    let n = face.str_to_glyphs(text, &mut glyphs);
    match glyphs.get(..n) {
        Some(found) => found.iter().all(|&g| g != 0),
        None => text.chars().all(|c| has(face, c)),
    }
}

/// `face` at `size`, positioned to the subpixel like every run the kit draws. Linear metrics
/// keep a letter's advance unrounded, so a line is as wide on FreeType as on CoreText and a
/// box that holds it on one platform holds it on all.
fn sized(face: &Typeface, size: f64) -> Font {
    let mut f = Font::new(face.clone(), size as f32);
    f.set_subpixel(true);
    f.set_linear_metrics(true);
    f
}

/// What becomes of the letters that go into a layer.
#[derive(Default)]
enum Letters {
    /// Each is drawn where its words have it.
    #[default]
    Own,
    /// None is drawn: where each would be is noted, px across the device.
    Noted(Vec<f32>),
    /// Each is drawn at the next one of these.
    At(Vec<f32>),
}

/// Draws the `glyphs` of a run from `at`, each where it stands on `canvas` outside of any layer.
///
/// Skia puts a glyph on a whole pixel down and a quarter of one across, rounded from the sum of its
/// offset in the run and the run's place on the device. A layer is a device with a corner of its own:
/// there the sum has another rounding error, and a glyph half-way between two quarters goes to the
/// other one. This rounds the sum that the canvas has, and hands Skia places that are no longer
/// half-way. Of a canvas that scales or turns, whose letters stand elsewhere in each frame, it keeps
/// `offsets`.
fn draw_steady(
    canvas: &Canvas,
    glyphs: &[GlyphId],
    offsets: &[Point],
    at: Point,
    font: &Font,
    paint: &Paint,
) {
    let m = canvas.local_to_device_as_3x3();
    if !m.is_translate() {
        return canvas.draw_glyphs_at(glyphs, offsets, at, font, paint);
    }
    let (dx, dy) = (m.translate_x(), m.translate_y());
    let (x, y) = (at.x + dx + 0.125, at.y + dy + 0.5);
    let steady = |o: &Point| {
        let across = ((o.x + x) * 4.0).floor() / 4.0;
        Point::new(across - dx, (o.y + y).floor() - dy)
    };
    let places: Vec<Point> = offsets.iter().map(steady).collect();
    canvas.draw_glyphs_at(glyphs, &places[..], Point::default(), font, paint);
}

fn font_style(w: W) -> FontStyle {
    use skia_safe::font_style::{Slant, Weight, Width};
    match w {
        W::Regular => FontStyle::normal(),
        W::Medium => FontStyle::new(Weight::MEDIUM, Width::NORMAL, Slant::Upright),
        W::SemiBold => FontStyle::new(Weight::SEMI_BOLD, Width::NORMAL, Slant::Upright),
        W::Bold => FontStyle::bold(),
    }
}

/// Paragraph shape. A tag, not a loose `(TextAlign, Option<usize>)` pair: those two
/// are not independent, and this is half of a hash key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Para {
    Centered,
    Leading,
    /// Left-aligned, one ellipsized line.
    Heading,
    /// Left-aligned, three lines then an ellipsis.
    Title,
}

impl Para {
    fn style(self) -> (TextAlign, Option<usize>) {
        match self {
            Para::Centered => (TextAlign::Center, None),
            Para::Leading => (TextAlign::Left, None),
            Para::Heading => (TextAlign::Left, Some(1)),
            Para::Title => (TextAlign::Left, Some(3)),
        }
    }
}

/// Everything that changes the shaped result. Floats ride as bits: sizes are
/// `k`-scaled so never whole, and `f32` is not `Hash`. Same `k` → same bits.
#[derive(PartialEq, Eq, Hash)]
struct ParaKey {
    text: String,
    kind: Para,
    weight: W,
    size: u64,
    max_w: u32,
    /// ARGB, as `[a, r, g, b]`.
    color: [u8; 4],
    /// [`Styled::pitch`], where it is set.
    pitch: Option<u64>,
    /// The UI language: it picks the Han face.
    lang: &'static str,
}

struct Cached {
    para: Paragraph,
    used: u64,
}

/// Cap before cold entries drop. A screen is well under this; the library can page
/// thousands of titles and would otherwise keep every one.
const PARA_CACHE_MAX: usize = 512;

/// Shape one paragraph. Free function: the cache hands a `&ParaKey` borrowed from
/// the map being inserted into, which rules out `&self` across the call.
fn shape(collection: &FontCollection, families: &[String], key: &ParaKey) -> Paragraph {
    let (align, clamp) = key.kind.style();
    let mut style = ParagraphStyle::new();
    style.set_text_align(align);
    if let Some(lines) = clamp {
        style.set_max_lines(lines);
        style.set_ellipsis("\u{2026}");
    }
    let mut ts = TextStyle::new();
    ts.set_font_families(families);
    ts.set_locale(font_lang(key.lang));
    ts.set_font_size(f64::from_bits(key.size) as f32);
    let [a, r, g, b] = key.color;
    ts.set_color(skia_safe::Color::from_argb(a, r, g, b));
    ts.set_font_style(font_style(key.weight));
    if let Some(pitch) = key.pitch {
        ts.set_height(f64::from_bits(pitch) as f32);
        ts.set_height_override(true);
        // The air is as much over the letters as under them.
        ts.set_half_leading(true);
    }
    style.set_text_style(&ts);
    let mut builder = ParagraphBuilder::new(&style, collection.clone());
    builder.add_text(&key.text);
    let mut p = builder.build();
    p.layout(f32::from_bits(key.max_w));
    p
}

/// Embedded so a bare gamescope session with no font packages still looks right.
/// fontconfig still serves CJK fallback where it exists.
const GEIST_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Geist-Regular.otf");
const GEIST_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/Geist-Medium.otf");
const GEIST_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Geist-SemiBold.otf");
const GEIST_BOLD: &[u8] = include_bytes!("../../assets/fonts/Geist-Bold.otf");

/// [`build_fonts_with`] and no faces of the host's own.
pub fn build_fonts() -> Result<Fonts> {
    build_fonts_with(&[])
}

/// Geist, then `fallback`'s faces for the chars it lacks, then the system's. A host with no
/// system fonts (a console, the browser) hands a CJK face here, or every Han, kana and Hangul
/// char draws as a box. Each blob is one face; of a collection, its first. One system
/// manager makes the faces and serves the system's.
pub fn build_fonts_with(fallback: &[&[u8]]) -> Result<Fonts> {
    let system = FontMgr::new();
    build(fallback, system.clone(), system)
}

/// Fonts with no system faces: what a test draws does not hang on the machine's fonts.
#[cfg(test)]
pub(crate) fn test_fonts(fallback: &[&[u8]]) -> Fonts {
    build(fallback, FontMgr::new(), FontMgr::empty()).expect("faces load")
}

/// A face for chars Geist lacks: Lucide's icons, at private-use-area codepoints.
#[cfg(test)]
pub(crate) const TEST_FALLBACK: &[u8] =
    include_bytes!("../../../../../assets/lucide/font/lucide.ttf");

/// Geist and `fallback` made by `mgr`; `system` draws the chars none of them has.
fn build(fallback: &[&[u8]], mgr: FontMgr, system: FontMgr) -> Result<Fonts> {
    let geist = |bytes, which: &str| {
        (mgr.new_from_data(Data::new_copy(bytes), None))
            .ok_or_else(|| anyhow!("embedded Geist face rejected: {which}"))
    };
    let regular = geist(GEIST_REGULAR, "Regular")?;
    let medium = geist(GEIST_MEDIUM, "Medium")?;
    let semibold = geist(GEIST_SEMIBOLD, "SemiBold")?;
    let bold = geist(GEIST_BOLD, "Bold")?;

    // Asset provider first: all four weights under one "Geist" alias so style matching
    // picks the face, the host's faces each under their own; system manager is fallback.
    let mut provider = TypefaceFontProvider::new();
    for tf in [&regular, &medium, &semibold, &bold] {
        provider.register_typeface(tf.clone(), Some("Geist"));
    }
    let mut collection = FontCollection::new();
    collection.set_asset_font_manager(Some(provider.clone().into()));
    collection.set_default_font_manager(system, None);
    let mut fonts = Fonts {
        regular,
        medium,
        semibold,
        bold,
        collection,
        provider,
        mgr,
        extra: Vec::new(),
        families: vec!["Geist".to_owned()],
        fallback: RefCell::default(),
        missing: RefCell::default(),
        paragraphs: RefCell::new(HashMap::new()),
        digits: Default::default(),
        frame: Cell::new(0),
        layer: Cell::new(false),
        letters: RefCell::default(),
    };
    fonts.add_fallback(fallback)?;
    Ok(fonts)
}

impl Fonts {
    fn face(&self, w: W) -> &Typeface {
        match w {
            W::Regular => &self.regular,
            W::Medium => &self.medium,
            W::SemiBold => &self.semibold,
            W::Bold => &self.bold,
        }
    }

    /// How many of the host's own faces it holds. Text may measure another size once it grows.
    pub(crate) fn faces(&self) -> usize {
        self.extra.len()
    }

    /// Register `faces` after the fallback faces already held; each blob is one face, made by
    /// the manager that made Geist. What was found or shaped without them is dropped, so the
    /// next draw uses them. On an error none is added.
    pub fn add_fallback(&mut self, faces: &[&[u8]]) -> Result<()> {
        let loaded = (faces.iter().enumerate())
            .map(|(i, bytes)| {
                (self.mgr.new_from_data(Data::new_copy(bytes), None))
                    .ok_or_else(|| anyhow!("fallback face rejected: {i}"))
            })
            .collect::<Result<Vec<_>>>()?;
        for tf in loaded {
            let family = format!("pf-fallback-{}", self.extra.len());
            (self.provider).register_typeface(tf.clone(), Some(family.as_str()));
            self.families.push(family);
            self.extra.push(tf);
        }
        *self.fallback.get_mut() = Fallback::default();
        self.paragraphs.get_mut().clear();
        self.collection.clear_caches();
        Ok(())
    }

    /// The chars no face could draw since the last call, each once. A host that fetches faces
    /// on demand reads this after a frame and hands the faces to [`Self::add_fallback`].
    pub fn take_missing(&self) -> String {
        std::mem::take(&mut *self.missing.borrow_mut())
            .into_iter()
            .collect()
    }

    /// Geist alone. Text goes through [`measure`](Self::measure) and [`draw`](Self::draw),
    /// which reach past Geist for a char it lacks.
    pub fn font(&self, w: W, size: f64) -> Font {
        sized(self.face(w), size)
    }

    /// The face that draws `c`: Geist when it has the glyph, else [`Self::fallback`], else
    /// Geist's missing-glyph box. ASCII is always Geist, as [`Self::runs`] takes it.
    fn face_for(&self, c: char, w: W) -> Typeface {
        let geist = self.face(w);
        if c.is_ascii() || has(geist, c) {
            return geist.clone();
        }
        self.fallback(c, w).unwrap_or_else(|| geist.clone())
    }

    /// The face for `c`, which Geist lacks: the host's, else the system's for the UI language.
    /// `None` when no face has it, and `c` joins [`Self::take_missing`].
    fn fallback(&self, c: char, w: W) -> Option<Typeface> {
        let lang = pf_l10n::language();
        let mut fb = self.fallback.borrow_mut();
        if fb.lang != lang {
            *fb = Fallback {
                lang,
                ..Fallback::default()
            };
        }
        if let Some(face) = fb.chars.get(&(c, w)) {
            return face.clone();
        }
        let page = (u32::from(c) >> 8, w);
        let mut face = self.extra.iter().find(|f| has(f, c)).cloned();
        if face.is_none() {
            face = fb.pages.get(&page).filter(|f| has(f, c)).cloned();
        }
        if face.is_none() {
            // The paragraph path's own lookup, so a title and its card label share a face.
            face = (self.collection.clone())
                .default_fallback_char_and_families(
                    c as Unichar,
                    &["Geist"],
                    font_style(w),
                    font_lang(lang),
                    None,
                )
                .filter(|f| has(f, c));
            match &face {
                Some(f) => {
                    fb.pages.insert(page, f.clone());
                }
                None => {
                    self.missing.borrow_mut().insert(c);
                }
            }
        }
        fb.chars.insert((c, w), face.clone());
        face
    }

    /// `text` cut where its face changes. `None` when Geist draws all of it, so the common
    /// line stays one `draw_str` and pure ASCII costs one scan.
    fn runs<'t>(&self, text: &'t str, w: W) -> Option<Vec<(&'t str, Typeface)>> {
        let geist = self.face(w);
        if text.is_ascii() || covers(geist, text) {
            return None;
        }
        let mut runs = Vec::new();
        let (mut start, mut face) = (0, geist.clone());
        for (i, c) in text.char_indices() {
            let next = self.face_for(c, w);
            if next.unique_id() != face.unique_id() {
                if i > start {
                    runs.push((&text[start..i], face));
                }
                (start, face) = (i, next);
            }
        }
        runs.push((&text[start..], face));
        Some(runs)
    }

    /// The advance [`draw`](Self::draw) gives `text`.
    pub fn measure(&self, text: &str, w: W, size: f64) -> f32 {
        match self.runs(text, w) {
            None => self.font(w, size).measure_str(text, None).0,
            Some(runs) => (runs.iter())
                .map(|(t, face)| sized(face, size).measure_str(t, None).0)
                .sum(),
        }
    }

    /// Whether what is drawn from here on goes into a layer that is no larger than it has to be. Its
    /// letters then stand where they do without one ([`draw_steady`]).
    pub(crate) fn in_layer(&self, on: bool) {
        self.layer.set(on);
    }

    /// Where `draw` has each letter of its words in a layer, px across the device. It draws nothing.
    pub(crate) fn note_letters(&self, draw: impl FnOnce()) -> Vec<f32> {
        #[cfg(test)]
        let runs = crate::textprobe::pause();
        let layer = self.layer.replace(true);
        self.letters.replace(Letters::Noted(Vec::new()));
        draw();
        self.layer.set(layer);
        #[cfg(test)]
        crate::textprobe::resume(runs);
        match self.letters.take() {
            Letters::Noted(places) => places,
            _ => Vec::new(),
        }
    }

    /// Has `draw` put the letters of its words at `places`, as [`Self::note_letters`] has them.
    pub(crate) fn letters_at(&self, places: Vec<f32>, draw: impl FnOnce()) {
        self.letters.replace(Letters::At(places));
        draw();
        self.letters.take();
    }

    /// Draws the `glyphs` of a run into a layer ([`draw_steady`]), or does with them as [`Letters`] says.
    fn in_layer_from(
        &self,
        canvas: &Canvas,
        glyphs: &[GlyphId],
        offsets: &[Point],
        at: Point,
        font: &Font,
        paint: &Paint,
    ) {
        let m = canvas.local_to_device_as_3x3();
        match &mut *self.letters.borrow_mut() {
            Letters::Own => draw_steady(canvas, glyphs, offsets, at, font, paint),
            Letters::Noted(places) => {
                let across = |o: &Point| (at.x + o.x) * m.scale_x() + m.translate_x();
                places.extend(offsets.iter().map(across));
            }
            Letters::At(places) => {
                let own = places.drain(..glyphs.len().min(places.len()));
                let across = own.map(|x| (x - m.translate_x()) / m.scale_x() - at.x);
                let put = |(o, x): (&Point, f32)| Point::new(x, o.y);
                let offsets: Vec<Point> = offsets.iter().zip(across).map(put).collect();
                let glyphs = &glyphs[..offsets.len()];
                canvas.draw_glyphs_at(glyphs, &offsets[..], at, font, paint);
            }
        }
    }

    /// One face's run of [`Self::put`].
    fn run(&self, canvas: &Canvas, text: &str, at: Point, font: &Font, paint: &Paint) {
        if !self.layer.get() {
            canvas.draw_str(text, at, font, paint);
            return;
        }
        let glyphs = font.str_to_glyphs_vec(text);
        let mut offsets = vec![Point::default(); glyphs.len()];
        font.get_pos(&glyphs, &mut offsets, None);
        self.in_layer_from(canvas, &glyphs, &offsets, at, font, paint);
    }

    /// The glyphs that [`Self::figures`] draws 0 to 9 with. Geist has digits of one width under
    /// the font feature `tnum`, which only a shaped text reaches. A face without them gives its
    /// plain digits.
    fn digits(&self, w: W) -> &[GlyphId; 10] {
        self.digits[w as usize].get_or_init(|| {
            const ALL: &str = "0123456789";
            let mut text = TextStyle::new();
            text.set_font_families(&["Geist"]);
            text.set_font_style(font_style(w));
            text.add_font_feature("tnum", 1);
            let mut style = ParagraphStyle::new();
            style.set_text_style(&text);
            let mut builder = ParagraphBuilder::new(&style, self.collection.clone());
            builder.add_text(ALL);
            let mut line = builder.build();
            line.layout(f32::INFINITY);
            let mut shaped = Vec::new();
            line.visit(|_, run| shaped.extend(run.into_iter().flat_map(|r| r.glyphs())));

            let font = self.font(w, 1000.0);
            let one_width = |ids: &[GlyphId; 10]| {
                let mut widths = [0.0; 10];
                font.get_widths(ids, &mut widths);
                widths.iter().all(|w| *w == widths[0])
            };
            (shaped.try_into().ok().filter(one_width)).unwrap_or_else(|| {
                let mut plain = [0; 10];
                font.str_to_glyphs(ALL, &mut plain);
                plain
            })
        })
    }

    /// Draws `text` with every digit as wide as any other, so a number that changes moves nothing
    /// beside it. Answers the advance, and with no canvas only that. A digit narrower than the
    /// widest one, of a face that has no digits of one width, stands in the middle of its cell.
    /// The advances add up in `f64`, where the sum is exact: two numbers of as many digits are as
    /// wide to the last bit, wherever the point stands in them.
    fn figures(&self, to: Option<(&Canvas, Point, Color4f)>, text: &str, w: W, size: f64) -> f32 {
        let digits = self.digits(w);
        let mut wide = [0.0; 10];
        self.font(w, size).get_widths(digits, &mut wide);
        let cell = wide.into_iter().fold(0.0, f32::max);
        let whole = || vec![(text, self.face(w).clone())];
        let mut pen = 0.0_f64;
        for (part, face) in self.runs(text, w).unwrap_or_else(whole) {
            let font = sized(&face, size);
            let mut glyphs = font.str_to_glyphs_vec(part);
            let mut widths = vec![0.0; glyphs.len()];
            font.get_widths(&glyphs, &mut widths);
            let mut offsets = Vec::with_capacity(glyphs.len());
            for ((c, glyph), width) in part.chars().zip(&mut glyphs).zip(widths) {
                let digit = c.to_digit(10).map(|d| d as usize);
                let air = digit.map_or(0.0, |d| (cell - wide[d]) / 2.0);
                *glyph = digit.map_or(*glyph, |d| digits[d]);
                offsets.push(Point::new((pen + f64::from(air)) as f32, 0.0));
                pen += f64::from(digit.map_or(width, |_| cell));
            }
            let Some((canvas, at, color)) = to else {
                continue;
            };
            if self.layer.get() {
                draw_steady(canvas, &glyphs, &offsets, at, &font, &fill(color));
            } else {
                canvas.draw_glyphs_at(&glyphs, &offsets[..], at, &font, &fill(color));
            }
            #[cfg(test)]
            {
                let left = offsets.first().map_or(pen as f32, |o| o.x);
                let run = (at.x + left, pen as f32 - left);
                let rows = (at.y - size as f32 * 0.8, at.y + size as f32 * 0.25);
                let missing = glyphs.contains(&0);
                crate::textprobe::run(canvas, part, run, rows, color.a, None, missing);
            }
        }
        pen as f32
    }

    /// `draw_str` at a baseline, not a top edge.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        canvas: &Canvas,
        text: &str,
        x: f64,
        baseline: f64,
        w: W,
        size: f64,
        color: Color4f,
    ) {
        self.put(canvas, text, x, baseline, w, size, color, None)
    }

    /// These fonts at `style`, scaled by `k`: what a screen draws its text with.
    pub fn at(&self, style: Type, k: f64) -> Styled<'_> {
        Styled {
            fonts: self,
            weight: style.weight,
            size: style.size * k,
            pitch: None,
        }
    }

    /// [`draw`](Self::draw) for a run its caller gave `boxed` width. Each face's run sits on
    /// the one baseline, after the runs before it. The text probe checks the run against
    /// `boxed`, else the canvas clip.
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(unused_variables))]
    fn put(
        &self,
        canvas: &Canvas,
        text: &str,
        x: f64,
        baseline: f64,
        w: W,
        size: f64,
        color: Color4f,
        boxed: Option<f64>,
    ) {
        let paint = fill(color);
        let runs = self.runs(text, w);
        match &runs {
            None => {
                let font = self.font(w, size);
                let at = Point::new(x as f32, baseline as f32);
                self.run(canvas, text, at, &font, &paint);
            }
            Some(runs) => {
                let mut pen = x as f32;
                for (t, face) in runs {
                    let font = sized(face, size);
                    let at = Point::new(pen, baseline as f32);
                    self.run(canvas, t, at, &font, &paint);
                    pen += font.measure_str(t, None).0;
                }
            }
        }
        #[cfg(test)]
        {
            let whole = [(text, self.face(w).clone())];
            let runs = runs.as_deref().unwrap_or(&whole);
            let missing = (runs.iter()).any(|(t, face)| t.chars().any(|c| !has(face, c)));
            let advance: f32 = (runs.iter())
                .map(|(t, face)| sized(face, size).measure_str(t, None).0)
                .sum();
            crate::textprobe::run(
                canvas,
                text,
                (x as f32, advance),
                (
                    (baseline - size * 0.8) as f32,
                    (baseline + size * 0.25) as f32,
                ),
                color.a,
                boxed.map(|b| b as f32),
                missing,
            );
        }
    }

    /// Bump the paragraph-cache clock. Entries not drawn this frame or the last
    /// are eviction candidates. Called once per window frame, however many consoles it draws.
    /// Under test, the frame's record of focus plates starts empty here.
    pub fn begin_frame(&self) {
        self.frame.set(self.frame.get().wrapping_add(1));
        #[cfg(test)]
        crate::render::frame_begins();
    }

    #[cfg(test)]
    pub(crate) fn clock(&self) -> u64 {
        self.frame.get()
    }

    /// Draw a cached paragraph and return the width of its longest line and its laid-out height. `at` is
    /// top-left and is not part of the key. With no canvas it only shapes, for a caller placing
    /// a block by a title's height before drawing it. A shape no face completes adds its
    /// chars to [`Self::take_missing`].
    #[allow(clippy::too_many_arguments)]
    fn draw_paragraph(
        &self,
        canvas: Option<&Canvas>,
        text: &str,
        kind: Para,
        w: W,
        size: f64,
        color: Color4f,
        max_w: f64,
        pitch: Option<f64>,
        at: Point,
    ) -> (f64, f64) {
        let frame = self.frame.get();
        // Owned key: a hit still allocates a `String`. Cheap next to a reshape.
        let key = ParaKey {
            text: text.to_owned(),
            kind,
            weight: w,
            size: size.to_bits(),
            max_w: (max_w as f32).to_bits(),
            color: {
                // 8-bit ARGB the paragraph bakes, not the `Color4f`: two floats that
                // round to the same pixel share an entry.
                let c = color.to_color();
                [c.a(), c.r(), c.g(), c.b()]
            },
            pitch: pitch.map(f64::to_bits),
            lang: pf_l10n::language(),
        };
        let mut cache = self.paragraphs.borrow_mut();
        let entry = cache.entry(key).or_insert_with_key(|k| {
            let mut para = shape(&self.collection, &self.families, k);
            if para.unresolved_glyphs().is_some_and(|n| n > 0) {
                let lost = para.unresolved_codepoints().into_iter();
                (self.missing.borrow_mut())
                    .extend(lost.filter_map(|u| char::from_u32(u32::try_from(u).ok()?)));
            }
            Cached { para, used: frame }
        });
        entry.used = frame;
        if let Some(canvas) = canvas {
            if self.layer.get() {
                let paint = fill(Color4f::from(color.to_color()));
                entry.para.visit(|_, run| {
                    if let Some(run) = run {
                        let (at, font) = (at + run.origin(), run.font());
                        let (glyphs, places) = (run.glyphs(), run.positions());
                        self.in_layer_from(canvas, glyphs, places, at, font, &paint);
                    }
                });
            } else {
                entry.para.paint(canvas, at);
            }
            #[cfg(test)]
            {
                let line = entry.para.longest_line();
                let lead = if kind == Para::Centered {
                    (max_w as f32 - line) / 2.0
                } else {
                    0.0
                };
                let rows = (at.y, at.y + entry.para.height());
                let missing = entry.para.unresolved_glyphs().is_some_and(|n| n > 0);
                let run = (at.x + lead, line);
                crate::textprobe::run(
                    canvas,
                    text,
                    run,
                    rows,
                    color.a,
                    Some(max_w as f32),
                    missing,
                );
            }
        }
        let size = (
            f64::from(entry.para.longest_line()),
            f64::from(entry.para.height()),
        );
        // Reap entries not drawn this frame or the last (`used + 1 >= frame`).
        if cache.len() > PARA_CACHE_MAX {
            cache.retain(|_, c| c.used + 1 >= frame);
        }
        size
    }

    /// Centered wrapping paragraph; `y` is the top edge (CJK fallback).
    #[allow(clippy::too_many_arguments)]
    pub fn centered(
        &self,
        canvas: &Canvas,
        text: &str,
        w: W,
        size: f64,
        color: Color4f,
        cx: f64,
        y: f64,
        max_w: f64,
    ) {
        let at = Point::new((cx - max_w / 2.0) as f32, y as f32);
        self.draw_paragraph(
            Some(canvas),
            text,
            Para::Centered,
            w,
            size,
            color,
            max_w,
            None,
            at,
        );
    }

    /// Left-aligned twin of [`centered`](Self::centered). Same paragraph path (CJK
    /// fallback); chrome cannot use `draw`/`draw_clipped` instead. Returns the laid-out
    /// height, so what follows can sit under the wrap.
    #[allow(clippy::too_many_arguments)]
    pub fn leading(
        &self,
        canvas: &Canvas,
        text: &str,
        w: W,
        size: f64,
        color: Color4f,
        x: f64,
        y: f64,
        max_w: f64,
    ) -> f64 {
        let at = Point::new(x as f32, y as f32);
        self.draw_paragraph(
            Some(canvas),
            text,
            Para::Leading,
            w,
            size,
            color,
            max_w,
            None,
            at,
        )
        .1
    }

    /// Left-aligned title at `(x, y)` top edge, at most three lines then an ellipsis.
    /// Returns the laid-out height so the lines under it follow the wrap.
    #[allow(clippy::too_many_arguments)]
    pub fn title(
        &self,
        canvas: &Canvas,
        text: &str,
        w: W,
        size: f64,
        color: Color4f,
        x: f64,
        y: f64,
        max_w: f64,
    ) -> f64 {
        let at = Point::new(x as f32, y as f32);
        self.draw_paragraph(
            Some(canvas),
            text,
            Para::Title,
            w,
            size,
            color,
            max_w,
            None,
            at,
        )
        .1
    }

    /// The height [`title`](Self::title) draws at `max_w`, without drawing it. Same
    /// cache entry, so measuring before drawing shapes once.
    pub fn title_height(&self, text: &str, w: W, size: f64, color: Color4f, max_w: f64) -> f64 {
        let at = Point::new(0.0, 0.0);
        self.draw_paragraph(None, text, Para::Title, w, size, color, max_w, None, at)
            .1
    }

    /// Left-aligned heading at `(x, y)`, one ellipsized line at `max_w`. A wrap would
    /// run under the controller chip and push a second line into the content.
    #[allow(clippy::too_many_arguments)]
    pub fn heading(
        &self,
        canvas: &Canvas,
        text: &str,
        w: W,
        size: f64,
        color: Color4f,
        x: f64,
        y: f64,
        max_w: f64,
    ) {
        let at = Point::new(x as f32, y as f32);
        self.draw_paragraph(
            Some(canvas),
            text,
            Para::Heading,
            w,
            size,
            color,
            max_w,
            None,
            at,
        );
    }

    /// One line, ellipsized to `max_w`, at a baseline. For titles that exceed their tile.
    /// Each char is measured in the face that draws it, so the cut fits what is drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_clipped(
        &self,
        canvas: &Canvas,
        text: &str,
        x: f64,
        baseline: f64,
        w: W,
        size: f64,
        color: Color4f,
        max_w: f64,
    ) {
        if self.measure(text, w, size) <= max_w as f32 {
            self.put(canvas, text, x, baseline, w, size, color, Some(max_w));
            return;
        }
        let ell = "…";
        let ell_w = self.measure(ell, w, size);
        let runs = (self.runs(text, w)).unwrap_or_else(|| vec![(text, self.face(w).clone())]);
        let (mut used, mut end) = (0.0f32, 0);
        // Measure from a stack buffer, not a `String` per character: this runs
        // every over-long title, every frame.
        let mut buf = [0u8; 4];
        'fit: for (t, face) in &runs {
            let font = sized(face, size);
            for ch in t.chars() {
                let cw = font.measure_str(&*ch.encode_utf8(&mut buf), None).0;
                if used + cw + ell_w > max_w as f32 {
                    break 'fit;
                }
                used += cw;
                end += ch.len_utf8();
            }
        }
        let fitted = format!("{}{ell}", &text[..end]);
        #[cfg(test)]
        crate::textprobe::cut_next();
        self.put(canvas, &fitted, x, baseline, w, size, color, Some(max_w));
    }
}

/// [`Fonts`] at one style and scale, from [`Fonts::at`]. Each call is the [`Fonts`] call of the
/// same name at this weight and size, so a site that moves onto it draws the same pixels.
#[derive(Clone, Copy)]
pub struct Styled<'f> {
    fonts: &'f Fonts,
    weight: W,
    /// Device px.
    size: f64,
    /// [`Self::pitch`]
    pitch: Option<f64>,
}

impl Styled<'_> {
    /// The same with its paragraphs' lines `em` of the size apart, for [`centered`](Self::centered)
    /// and [`leading`](Self::leading): [`pitch`](super::pitch) has the shares. Without it they are as
    /// far apart as the face says.
    pub(crate) fn pitch(self, em: f64) -> Self {
        Styled {
            pitch: Some(em),
            ..self
        }
    }

    /// The size, device px.
    pub fn size(&self) -> f64 {
        self.size
    }

    pub fn measure(&self, text: &str) -> f32 {
        self.fonts.measure(text, self.weight, self.size)
    }

    pub fn draw(&self, canvas: &Canvas, text: &str, x: f64, baseline: f64, color: Color4f) {
        self.fonts
            .draw(canvas, text, x, baseline, self.weight, self.size, color);
    }

    /// The advance [`figures`](Self::figures) gives `text`.
    pub(crate) fn measure_figures(&self, text: &str) -> f32 {
        self.fonts.figures(None, text, self.weight, self.size)
    }

    /// [`draw`](Self::draw) with digits of one width ([`Fonts::figures`]).
    pub(crate) fn figures(&self, canvas: &Canvas, text: &str, at: Point, color: Color4f) {
        let to = Some((canvas, at, color));
        self.fonts.figures(to, text, self.weight, self.size);
    }

    pub fn draw_clipped(
        &self,
        canvas: &Canvas,
        text: &str,
        x: f64,
        baseline: f64,
        color: Color4f,
        max_w: f64,
    ) {
        self.fonts.draw_clipped(
            canvas,
            text,
            x,
            baseline,
            self.weight,
            self.size,
            color,
            max_w,
        );
    }

    /// One line from `x`, its capitals centred on the line `cy`.
    pub fn mid(&self, canvas: &Canvas, text: &str, x: f64, cy: f64, color: Color4f) {
        self.draw(canvas, text, x, cy + self.size * HALF_CAP, color);
    }

    /// [`mid`](Self::mid), centred on `cx` as well.
    pub fn mid_centered(&self, canvas: &Canvas, text: &str, cx: f64, cy: f64, color: Color4f) {
        let tw = f64::from(self.measure(text));
        let baseline = cy + self.size * HALF_CAP;
        self.draw(canvas, text, cx - tw / 2.0, baseline, color);
    }

    pub fn centered(
        &self,
        canvas: &Canvas,
        text: &str,
        color: Color4f,
        cx: f64,
        y: f64,
        max_w: f64,
    ) {
        let at = Point::new((cx - max_w / 2.0) as f32, y as f32);
        self.paragraph(Some(canvas), text, Para::Centered, color, max_w, at);
    }

    pub fn leading(
        &self,
        canvas: &Canvas,
        text: &str,
        color: Color4f,
        x: f64,
        y: f64,
        max_w: f64,
    ) -> f64 {
        let at = Point::new(x as f32, y as f32);
        self.paragraph(Some(canvas), text, Para::Leading, color, max_w, at)
            .1
    }

    /// [`leading`](Self::leading) in one line, which an ellipsis ends where `max_w` does.
    pub(crate) fn one_line(&self, canvas: &Canvas, text: &str, color: Color4f, max_w: f64) {
        let at = Point::default();
        self.paragraph(Some(canvas), text, Para::Heading, color, max_w, at);
    }

    /// The height [`leading`](Self::leading) draws at `max_w` in `color`, without drawing it.
    /// Same cache entry, so measuring before drawing shapes once.
    pub fn leading_height(&self, text: &str, color: Color4f, max_w: f64) -> f64 {
        self.leading_size(text, color, max_w).1
    }

    /// The width of the longest line that [`leading`](Self::leading) draws, and
    /// [`leading_height`](Self::leading_height).
    pub(crate) fn leading_size(&self, text: &str, color: Color4f, max_w: f64) -> (f64, f64) {
        self.paragraph(None, text, Para::Leading, color, max_w, Point::default())
    }

    /// [`Fonts::draw_paragraph`] at this weight, size and pitch.
    fn paragraph(
        &self,
        canvas: Option<&Canvas>,
        text: &str,
        kind: Para,
        color: Color4f,
        max_w: f64,
        at: Point,
    ) -> (f64, f64) {
        let (w, size, pitch) = (self.weight, self.size, self.pitch);
        self.fonts
            .draw_paragraph(canvas, text, kind, w, size, color, max_w, pitch, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words that are drawn at the places noted for others have each letter where those have it.
    #[test]
    fn letters_go_to_the_places_that_were_noted() {
        let fonts = build_fonts().unwrap();
        let shot = |draw: &dyn Fn(&Canvas)| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((300, 40)).unwrap();
            fonts.in_layer(true);
            draw(surface.canvas());
            fonts.in_layer(false);
            let map = surface.image_snapshot();
            map.peek_pixels().unwrap().bytes().unwrap().to_vec()
        };
        let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
        let at = |c: &Canvas, x: f64| fonts.draw(c, "Harbour Lights", x, 30.0, W::Bold, 24.0, ink);
        let there = shot(&|c| at(c, 40.0));
        assert!(there != shot(&|c| at(c, 10.0)));
        let moved = shot(&|c| {
            let places = fonts.note_letters(|| at(c, 40.0));
            fonts.letters_at(places, || at(c, 10.0));
        });
        assert!(there == moved);
    }

    /// A bad embedded face takes out every console screen at init.
    #[test]
    fn embedded_fonts_load() {
        let fonts = build_fonts().expect("Geist faces load");
        for w in [W::Regular, W::Medium, W::SemiBold, W::Bold] {
            assert!(fonts.measure("Punktfunk", w, 16.0) > 0.0);
        }
        // Heavier faces are wider at the same size: four distinct faces, not one reused.
        assert!(
            fonts.measure("Punktfunk", W::Bold, 16.0)
                > fonts.measure("Punktfunk", W::Regular, 16.0)
        );
    }

    /// A line is as wide per design unit at every scale. Advances rounded to the pixel move it
    /// by more than a unit, and a box that holds a name on one platform cuts it on another.
    #[test]
    fn a_line_is_as_wide_at_every_scale() {
        let fonts = build_fonts().unwrap();
        let dp = |k: f64| {
            f64::from(
                fonts
                    .at(Type::TILE, k)
                    .measure("DualSense Wireless Controller"),
            ) / k
        };
        for k in [0.75, 0.9, 1.125, 1.35] {
            assert!(
                (dp(k) - dp(1.0)).abs() < 0.5,
                "k {k}: {} against {}",
                dp(k),
                dp(1.0)
            );
        }
    }

    /// A style scales its size by `k` once and measures at its own weight.
    #[test]
    fn a_style_is_its_weight_at_its_size() {
        let fonts = test_fonts(&[]);
        let tile = fonts.at(Type::TILE, 1.5);
        let size = 17.0 * 1.5;
        assert_eq!(tile.size(), size);
        assert_eq!(tile.measure("Ready"), fonts.measure("Ready", W::Bold, size));
    }

    /// A paragraph with a set pitch has its lines that far apart, and one without keeps the face's own.
    #[test]
    fn a_paragraph_takes_the_pitch_it_is_given() {
        let (fonts, ink) = (test_fonts(&[]), Color4f::new(1.0, 1.0, 1.0, 1.0));
        let own = fonts.at(Type::GUIDE, 1.0);
        let set = own.pitch(pitch::BODY);
        let high = |style: Styled, lines| {
            let text = vec!["A line"; lines].join("\n");
            style.leading_height(&text, ink, 400.0)
        };
        assert_eq!([1, 3].map(|n| high(set, n)), [22.0, 66.0]);
        assert!(high(own, 3) < high(set, 3));
        assert_eq!(set.pitch(1.0).measure("A line"), own.measure("A line"));
    }

    /// Each weight has ten more digits, all of one width, and its plain 1 is not one of them. A
    /// number is as wide as any other with as many digits.
    #[test]
    fn figures_take_the_digits_of_one_width() {
        let fonts = test_fonts(&[]);
        for w in [W::Regular, W::Medium, W::SemiBold, W::Bold] {
            let digits = *fonts.digits(w);
            let font = fonts.font(w, 1000.0);
            assert_eq!(BTreeSet::from(digits).len(), 10);
            assert_ne!(digits[1], font.unichar_to_glyph('1' as Unichar));
            let mut widths = [0.0; 10];
            font.get_widths(&digits, &mut widths);
            assert!(widths[0] > 0.0 && widths.iter().all(|w| *w == widths[0]));
            let wide = |text| fonts.figures(None, text, w, 14.0);
            assert_eq!(wide("111.1 ms"), wide("408.4 ms"));
            assert_eq!(wide("0.000 ms"), wide("000.0 ms"), "the point's place");
        }
    }

    /// What is drawn is the 1 as wide as the other digits, not the plain one.
    #[test]
    fn figures_draw_the_wide_one() {
        let (fonts, ink) = (test_fonts(&[]), Color4f::new(1.0, 1.0, 1.0, 1.0));
        let drawn = |figures: bool| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((40, 40)).unwrap();
            let (canvas, note) = (surface.canvas(), fonts.at(Type::NOTE, 2.0));
            match figures {
                true => note.figures(canvas, "1", Point::new(4.0, 32.0), ink),
                false => note.draw(canvas, "1", 4.0, 32.0, ink),
            }
            surface.peek_pixels().unwrap().bytes().unwrap().to_vec()
        };
        assert_ne!(drawn(true), drawn(false));
    }

    /// A face with no digits of one width has its plain ones in cells as wide as its widest.
    #[test]
    fn plain_digits_stand_in_even_cells() {
        let fonts = test_fonts(&[]);
        let font = fonts.font(W::Medium, 14.0);
        let mut plain = [0; 10];
        font.str_to_glyphs("0123456789", &mut plain);
        assert!(fonts.digits[W::Medium as usize].set(plain).is_ok());
        let wide = |text| fonts.figures(None, text, W::Medium, 14.0);
        assert_eq!(wide("11"), wide("00"));
        assert_eq!(wide("11"), 2.0 * font.measure_str("0", None).0);
    }

    /// Latin and Cyrillic stay one Geist `draw_str`, at the width Geist alone gives.
    #[test]
    fn geist_text_takes_the_one_run_path() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let ascii: String = (' '..='~').collect();
        for text in [ascii.as_str(), "Einstellungen für Ŵéŕķ", "Настройки"] {
            assert!(fonts.runs(text, W::Medium).is_none(), "{text:?} split");
            let geist = fonts.font(W::Medium, 15.0).measure_str(text, None).0;
            assert_eq!(fonts.measure(text, W::Medium, 15.0), geist, "{text:?}");
        }
        // The ASCII shortcut skips the glyph check: Geist has every printable one.
        assert!(ascii.chars().all(|c| has(&fonts.medium, c)));
    }

    /// A char Geist lacks takes the fallback face's advance, and draw and measure agree.
    #[test]
    fn a_char_geist_lacks_draws_in_the_fallback_face() {
        let (text, icon) = ("Play \u{e58a}", "\u{e58a}");
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let runs = fonts
            .runs(text, W::Regular)
            .expect("the icon splits the line");
        assert_eq!(
            runs.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["Play ", icon]
        );
        let lucide = sized(&fonts.extra[0], 16.0).measure_str(icon, None).0;
        assert!(lucide > 0.0);
        let latin = fonts.measure("Play ", W::Regular, 16.0);
        assert_eq!(fonts.measure(text, W::Regular, 16.0), latin + lucide);
        // Without a fallback the box takes Geist's missing-glyph advance instead.
        let bare = test_fonts(&[]).measure(text, W::Regular, 16.0);
        assert_ne!(bare, latin + lucide);
        let mut surface = skia_safe::surfaces::raster_n32_premul((200, 40)).unwrap();
        let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
        crate::textprobe::begin();
        fonts.draw(surface.canvas(), text, 0.0, 30.0, W::Regular, 16.0, ink);
        let drawn = &crate::textprobe::end()[0];
        assert_eq!(drawn.x1 - drawn.x0, latin + lucide);
    }

    /// A face added to live fonts draws, on both text paths, the char that drew as a box,
    /// and the box was reported once.
    #[test]
    fn a_face_added_later_draws_what_was_missing() {
        let text = "Play \u{e58a}";
        let mut fonts = test_fonts(&[]);
        let mut surface = skia_safe::surfaces::raster_n32_premul((300, 80)).unwrap();
        let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
        let mut boxes = |fonts: &Fonts| {
            crate::textprobe::begin();
            let c = surface.canvas();
            fonts.draw(c, text, 0.0, 20.0, W::Regular, 16.0, ink);
            fonts.title(c, text, W::Regular, 16.0, ink, 0.0, 30.0, 280.0);
            (crate::textprobe::end().iter())
                .map(|r| r.missing)
                .collect::<Vec<_>>()
        };
        assert_eq!(boxes(&fonts), [true, true]);
        assert_eq!(fonts.take_missing(), "\u{e58a}");
        assert_eq!(fonts.take_missing(), "");
        fonts.add_fallback(&[TEST_FALLBACK]).unwrap();
        assert_eq!(boxes(&fonts), [false, false]);
        assert_eq!(fonts.take_missing(), "");
        assert!(fonts.add_fallback(&[b"not a font"]).is_err());
        assert_eq!(fonts.extra.len(), 1);
    }

    /// One system manager making the faces and serving the fallback resolves every char,
    /// added faces included, to the face separate managers did.
    #[test]
    fn a_shared_manager_resolves_the_faces_separate_ones_did() {
        let mut shared = build_fonts_with(&[]).unwrap();
        let mut separate = build(&[], FontMgr::new(), FontMgr::new()).unwrap();
        for fonts in [&mut shared, &mut separate] {
            fonts.add_fallback(&[TEST_FALLBACK]).unwrap();
        }
        let text = "Punktfunk Ж \u{e58a} 日本 한국 ①";
        for w in [W::Regular, W::Bold] {
            for c in text.chars() {
                let (a, b) = (shared.face_for(c, w), separate.face_for(c, w));
                assert_eq!(a.family_name(), b.family_name(), "{c:?}");
                assert_eq!(has(&a, c), has(&b, c), "{c:?}");
            }
            assert_eq!(
                shared.measure(text, w, 16.0),
                separate.measure(text, w, 16.0)
            );
        }
    }

    /// A long line of chars Geist lacks ellipsizes inside its box: Lucide icons always, and
    /// Japanese where this machine has a CJK face.
    #[test]
    fn a_fallback_line_ellipsizes_inside_its_box() {
        let icons: String = ('\u{e58a}'..='\u{e5a0}').collect();
        let cases = [
            (test_fonts(&[TEST_FALLBACK]), icons),
            (
                build_fonts().unwrap(),
                "日本語のとても長いゲームのタイトル".repeat(3),
            ),
        ];
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 60)).unwrap();
        let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
        for (fonts, text) in cases {
            let first = text.chars().next().unwrap();
            if !has(&fonts.face_for(first, W::Regular), first) {
                eprintln!("skipped {first:?}: no face on this machine has it");
                continue;
            }
            let max_w = 120.0;
            assert!(fonts.measure(&text, W::Regular, 16.0) > max_w as f32);
            crate::textprobe::begin();
            let c = surface.canvas();
            fonts.draw_clipped(c, &text, 10.0, 30.0, W::Regular, 16.0, ink, max_w);
            let run = crate::textprobe::end().remove(0);
            assert!(
                run.text.ends_with('…') && run.text.chars().count() > 2,
                "{run:?}"
            );
            assert!(run.x1 - run.x0 <= max_w as f32, "{run:?}");
            assert!(!run.missing, "{run:?}");
        }
    }

    /// Chinese reaches each font manager in the spelling its fallback list is tagged with.
    #[test]
    fn the_han_hint_matches_the_platform() {
        assert_eq!(font_lang("ja"), "ja");
        let (hans, hant) = (font_lang("zh-Hans"), font_lang("zh-TW"));
        if cfg!(target_os = "android") {
            assert_eq!((hans, hant), ("zh-Hans", "zh-Hant"));
        } else {
            assert_eq!((hans, hant), ("zh-CN", "zh-TW"));
        }
    }
}
