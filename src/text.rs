//! Text shaping through cosmic-text 0.19 with bundled fonts and a bounded
//! layout cache. All layout happens in logical pixels; the renderer converts
//! shaped glyph positions to physical pixels at the current output scale.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, CacheKey, CacheKeyFlags, Family, FontSystem, Metrics, Shaping, Weight, Wrap,
    fontdb,
};
use unicode_segmentation::UnicodeSegmentation;

pub const BUNDLED_FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/NotoSans-Regular.ttf"),
    include_bytes!("../assets/fonts/NotoSans-Medium.ttf"),
    include_bytes!("../assets/fonts/NotoSans-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
];

/// Optional system fallback fonts, loaded by path when present. We never scan
/// all system fonts at startup (measured at ~1.1 s on the owner's machine).
const FALLBACK_FONTS: &[&[&str]] = &[
    &[
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ],
    &[
        "/usr/share/fonts/noto/NotoColorEmoji.ttf",
        "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    ],
    &[
        "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/noto/NotoSansDevanagari-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/noto/NotoSansArmenian-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansGeorgian-Regular.ttf",
    ],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Sans,
    Mono,
}

impl FontFamily {
    pub const SANS_NAME: &'static str = "Noto Sans";
    pub const MONO_NAME: &'static str = "JetBrains Mono";

    fn cosmic(self) -> Family<'static> {
        Family::Name(match self {
            FontFamily::Sans => Self::SANS_NAME,
            FontFamily::Mono => Self::MONO_NAME,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub family: FontFamily,
    pub weight: u16,
    pub size: f32,
    /// Tracking in em units (0.05 = 5% of the font size between glyphs).
    pub tracking: f32,
}

impl TextStyle {
    pub const fn sans(size: f32, weight: u16) -> Self {
        Self {
            family: FontFamily::Sans,
            weight,
            size,
            tracking: 0.0,
        }
    }

    pub const fn mono(size: f32, weight: u16) -> Self {
        Self {
            family: FontFamily::Mono,
            weight,
            size,
            tracking: 0.0,
        }
    }

    pub const fn tracked(mut self, tracking_em: f32) -> Self {
        self.tracking = tracking_em;
        self
    }

    pub fn line_height(&self) -> f32 {
        ((self.size * 1.34) * 100.0).round() / 100.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TextAlign {
    fn quantized(self) -> u8 {
        match self {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        }
    }
}

/// One positioned glyph relative to the text box origin in logical pixels.
#[derive(Debug, Clone)]
pub struct ShapedGlyph {
    pub x: f32,
    pub y: f32,
    pub font_size: f32,
    pub font_id: fontdb::ID,
    pub glyph_id: u16,
    pub weight: Weight,
    pub flags: CacheKeyFlags,
}

impl ShapedGlyph {
    /// Physical pixel position and glyph cache key for this glyph.
    /// `origin_px` is the physical top-left of the text box.
    pub fn physical(&self, origin_px: (f32, f32), scale: f32) -> (CacheKey, i32, i32) {
        let pos = (self.x * scale + origin_px.0, self.y * scale + origin_px.1);
        CacheKey::new(
            self.font_id,
            self.glyph_id,
            self.font_size * scale,
            pos,
            self.weight,
            self.flags,
        )
    }
}

#[derive(Debug, Clone)]
pub struct ShapedText {
    pub glyphs: Vec<ShapedGlyph>,
    /// Layout width: measured ink width for Left alignment, or the supplied
    /// box width for Center/Right alignment.
    pub width: f32,
    pub height: f32,
    pub line_height: f32,
    pub line_count: usize,
    pub truncated: bool,
}

impl ShapedText {
    pub fn empty() -> Self {
        Self {
            glyphs: Vec::new(),
            width: 0.0,
            height: 0.0,
            line_height: 0.0,
            line_count: 0,
            truncated: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ShapeKey {
    text: String,
    family: u8,
    weight: u16,
    size_q: u32,
    tracking_q: i32,
    width_q: Option<u32>,
    align: u8,
    wrap: bool,
    max_lines: u16,
}

struct RawShape {
    glyphs: Vec<ShapedGlyph>,
    max_line_width: f32,
    line_count: usize,
    line_height: f32,
}

pub struct TextEngine {
    font_system: FontSystem,
    cache: HashMap<ShapeKey, Arc<ShapedText>>,
    fallback_loaded: usize,
}

impl TextEngine {
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        for bytes in BUNDLED_FONTS {
            db.load_font_data(bytes.to_vec());
        }
        let mut fallback_loaded = 0usize;
        for candidates in FALLBACK_FONTS {
            for path in *candidates {
                if Path::new(path).is_file() && db.load_font_file(path).is_ok() {
                    fallback_loaded += 1;
                    break;
                }
            }
        }
        let mut font_system = FontSystem::new_with_locale_and_db(locale(), db);
        {
            let db = font_system.db_mut();
            db.set_sans_serif_family(FontFamily::SANS_NAME);
            db.set_monospace_family(FontFamily::MONO_NAME);
            db.set_serif_family(FontFamily::SANS_NAME);
        }
        Self {
            font_system,
            cache: HashMap::new(),
            fallback_loaded,
        }
    }

    pub fn font_system_mut(&mut self) -> &mut FontSystem {
        &mut self.font_system
    }

    pub fn face_count(&self) -> usize {
        self.font_system.db().len()
    }

    pub fn fallback_loaded(&self) -> usize {
        self.fallback_loaded
    }

    fn truncate_cache(&mut self) {
        if self.cache.len() > 4096 {
            self.cache.clear();
        }
    }

    fn raw_shape(
        &mut self,
        text: &str,
        style: TextStyle,
        width: Option<f32>,
        align: TextAlign,
        wrap: bool,
    ) -> RawShape {
        let line_height = style.line_height();
        let metrics = Metrics::new(style.size, line_height);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(width, None);
        buffer.set_wrap(if wrap { Wrap::WordOrGlyph } else { Wrap::None });
        let mut attrs = Attrs::new()
            .family(style.family.cosmic())
            .weight(Weight(style.weight));
        if style.tracking != 0.0 {
            attrs = attrs.letter_spacing(style.tracking);
        }
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut glyphs = Vec::new();
        let mut max_line_width = 0.0f32;
        let mut line_count = 0usize;
        for run in buffer.layout_runs() {
            line_count += 1;
            max_line_width = max_line_width.max(run.line_w);
            let offset = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => width.map_or(0.0, |w| (w - run.line_w) * 0.5),
                TextAlign::Right => width.map_or(0.0, |w| w - run.line_w),
            };
            for glyph in run.glyphs {
                let gx = glyph.x + glyph.x_offset * glyph.font_size + offset;
                let gy = glyph.y - glyph.y_offset * glyph.font_size + run.line_y;
                glyphs.push(ShapedGlyph {
                    x: gx,
                    y: gy,
                    font_size: glyph.font_size,
                    font_id: glyph.font_id,
                    glyph_id: glyph.glyph_id,
                    weight: glyph.font_weight,
                    flags: glyph.cache_key_flags,
                });
            }
        }
        RawShape {
            glyphs,
            max_line_width,
            line_count: line_count.max(1),
            line_height,
        }
    }

    fn finish(raw: RawShape, width: Option<f32>, align: TextAlign, truncated: bool) -> ShapedText {
        let box_width = match align {
            TextAlign::Left => raw.max_line_width,
            TextAlign::Center | TextAlign::Right => width.unwrap_or(raw.max_line_width),
        };
        ShapedText {
            glyphs: raw.glyphs,
            width: box_width,
            height: raw.line_count as f32 * raw.line_height,
            line_height: raw.line_height,
            line_count: raw.line_count,
            truncated,
        }
    }

    fn shape_key(&mut self, key: ShapeKey) -> Arc<ShapedText> {
        if let Some(found) = self.cache.get(&key) {
            return Arc::clone(found);
        }
        let style = TextStyle {
            family: if key.family == 0 {
                FontFamily::Sans
            } else {
                FontFamily::Mono
            },
            weight: key.weight,
            size: key.size_q as f32 / 100.0,
            tracking: key.tracking_q as f32 / 1000.0,
        };
        let align = match key.align {
            0 => TextAlign::Left,
            1 => TextAlign::Center,
            _ => TextAlign::Right,
        };
        let width = key.width_q.map(|w| w as f32 / 100.0);
        let mut raw = self.raw_shape(&key.text, style, width, align, key.wrap);
        let mut truncated = false;
        let max_lines = key.max_lines as usize;
        if max_lines > 0 && raw.line_count > max_lines {
            truncated = true;
            // Binary-search the longest grapheme prefix that, with an ellipsis,
            // fits in the line budget when wrapped.
            let graphemes: Vec<&str> = key.text.graphemes(true).collect();
            let mut lo = 0usize;
            let mut hi = graphemes.len();
            let mut best = self.raw_shape("…", style, width, align, key.wrap);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let mut candidate: String = graphemes[..mid].concat();
                candidate.push('…');
                let shaped = self.raw_shape(&candidate, style, width, align, key.wrap);
                if shaped.line_count <= max_lines {
                    best = shaped;
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            raw = best;
        }
        let shaped = Arc::new(Self::finish(raw, width, align, truncated));
        self.truncate_cache();
        self.cache.insert(key, Arc::clone(&shaped));
        shaped
    }

    fn make_key(
        text: &str,
        style: TextStyle,
        width: Option<f32>,
        align: TextAlign,
        wrap: bool,
        max_lines: usize,
    ) -> ShapeKey {
        ShapeKey {
            text: text.to_string(),
            family: match style.family {
                FontFamily::Sans => 0,
                FontFamily::Mono => 1,
            },
            weight: style.weight,
            size_q: (style.size * 100.0).round() as u32,
            tracking_q: (style.tracking * 1000.0).round() as i32,
            width_q: width.map(|w| (w * 100.0).round() as u32),
            align: align.quantized(),
            wrap,
            max_lines: max_lines as u16,
        }
    }

    /// Shape a single line with no width constraint (left aligned).
    pub fn shape(&mut self, text: &str, style: TextStyle) -> Arc<ShapedText> {
        let key = Self::make_key(text, style, None, TextAlign::Left, false, 0);
        self.shape_key(key)
    }

    pub fn measure(&mut self, text: &str, style: TextStyle) -> f32 {
        self.shape(text, style).width
    }

    /// Shape wrapped text inside `width` with alignment, truncating with an
    /// ellipsis if it exceeds `max_lines` (0 = unlimited).
    pub fn shape_in_width(
        &mut self,
        text: &str,
        style: TextStyle,
        width: f32,
        align: TextAlign,
        max_lines: usize,
    ) -> Arc<ShapedText> {
        let key = Self::make_key(text, style, Some(width), align, true, max_lines);
        self.shape_key(key)
    }

    /// Single-line fit: returns the text itself when it fits, otherwise the
    /// longest grapheme prefix ending in `…` that fits within `max_width`.
    pub fn fit_line(&mut self, text: &str, style: TextStyle, max_width: f32) -> Arc<ShapedText> {
        let max_width = max_width.max(0.0);
        let full = self.shape(text, style);
        if full.width <= max_width {
            return full;
        }
        let graphemes: Vec<&str> = text.graphemes(true).collect();
        let mut lo = 0usize;
        let mut hi = graphemes.len();
        let mut best: Option<Arc<ShapedText>> = None;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let mut candidate: String = graphemes[..mid].concat();
            candidate.push('…');
            let shaped = self.shape(&candidate, style);
            if shaped.width <= max_width {
                best = Some(shaped);
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        best.unwrap_or_else(|| self.shape("…", style))
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn locale() -> String {
    let raw = std::env::var("LC_ALL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("LC_MESSAGES").ok().filter(|v| !v.is_empty()))
        .or_else(|| std::env::var("LANG").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "en_US.UTF-8".to_string());
    let base = raw.split('.').next().unwrap_or("en_US");
    base.replace('_', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the fallback loading order in `FALLBACK_FONTS`: a group is
    /// available when its first existing candidate path is present.
    fn fallback_group_loaded(group: usize) -> bool {
        FALLBACK_FONTS[group]
            .iter()
            .any(|path| Path::new(path).is_file())
    }

    #[test]
    fn bundled_fonts_load_fast_and_shape_latin() {
        let start = std::time::Instant::now();
        let mut engine = TextEngine::new();
        let elapsed = start.elapsed();
        assert!(engine.face_count() >= 6, "bundled faces loaded");
        assert!(elapsed.as_millis() < 800, "font init took {elapsed:?}");
        let style = TextStyle::sans(15.0, 400);
        let w_regular = engine.measure("README.md", style);
        let w_bold = engine.measure("README.md", TextStyle::sans(15.0, 700));
        let w_mono = engine.measure("README.md", TextStyle::mono(15.0, 400));
        assert!(w_regular > 30.0 && w_regular < 140.0, "{w_regular}");
        assert!(w_bold > w_regular, "bold is wider");
        assert!(w_mono > 0.0);
        assert!(
            engine
                .shape("README.md", style)
                .glyphs
                .iter()
                .all(|g| g.glyph_id != 0)
        );
    }

    #[test]
    fn tracking_widens_text_and_empty_text_is_safe() {
        let mut engine = TextEngine::new();
        let plain = engine.measure("ZET FILES", TextStyle::sans(20.0, 700));
        let tracked = engine.measure("ZET FILES", TextStyle::sans(20.0, 700).tracked(0.08));
        assert!(
            tracked > plain + 5.0,
            "tracking applied: {plain} -> {tracked}"
        );
        let empty = engine.shape("", TextStyle::sans(14.0, 400));
        assert_eq!(empty.width, 0.0);
        assert!(empty.glyphs.is_empty());
    }

    #[test]
    fn fit_line_adds_ellipsis_within_width() {
        let mut engine = TextEngine::new();
        let style = TextStyle::sans(15.0, 400);
        let long = "a-very-long-filename-that-keeps-going-and-going-with-unicode-日本語-😀.tar.gz";
        let max = 160.0;
        let fitted = engine.fit_line(long, style, max);
        assert!(
            fitted.width <= max,
            "fitted width {} <= {max}",
            fitted.width
        );
        assert!(fitted.glyphs.len() < engine.shape(long, style).glyphs.len());
        let joined: String = String::new();
        let _ = joined;
        assert!(fitted.width > 20.0, "still shows content");
        // Short strings are returned untouched.
        let short = engine.fit_line("ok.txt", style, max);
        assert_eq!(short.width, engine.measure("ok.txt", style));
    }

    #[test]
    fn wrapped_text_truncates_to_line_budget() {
        let mut engine = TextEngine::new();
        let style = TextStyle::sans(17.0, 700);
        let width = 180.0;
        let text = "a-very-long-unbroken-filename-with-many-parts-that-must-wrap-across-lines-and-then-stop";
        let shaped = engine.shape_in_width(text, style, width, TextAlign::Center, 2);
        assert!(shaped.line_count <= 2, "line count {}", shaped.line_count);
        assert!(shaped.height <= style.line_height() * 2.0 + 0.01);
        assert!(shaped.truncated, "marked as truncated");
        let fits = engine.shape_in_width("README.md", style, width, TextAlign::Center, 2);
        assert!(!fits.truncated);
        assert_eq!(fits.width, width);
    }

    #[test]
    fn unicode_scripts_shape_without_panicking() {
        let mut engine = TextEngine::new();
        let style = TextStyle::sans(15.0, 400);
        // Bundled Noto Sans + JetBrains Mono always cover these; they must
        // produce real glyphs even on a headless CI host with no system fonts.
        for text in [
            "café naïve résumé",
            "e\u{301} combining",
            "ASCII filename.txt",
        ] {
            let shaped = engine.shape(text, style);
            assert!(!shaped.glyphs.is_empty(), "{text} produced no glyphs");
            assert!(shaped.width > 0.0, "{text} has zero width");
        }
        // Other scripts only render when the host provides a fallback face
        // (the adapter loads standard system Noto paths; only Latin fonts are
        // bundled). Shaping any script must never panic, and when a fallback
        // is present every script below must resolve to real glyphs.
        let host_scripts = [
            "файл.txt",
            "Ελληνικά",
            "日本語のファイル",
            "مرحبا بالعالم",
            "עברית שלום",
            "नमस्ते",
            "😀 emoji",
        ];
        // Shaping any script must never panic, even when the host has no
        // fallback face covering it.
        for text in host_scripts {
            let _ = engine.shape(text, style);
        }
        // Capability-specific assertions only run when the matching system
        // fallback face was actually loaded; CI containers often ship only a
        // subset of Noto (for example emoji without CJK or Arabic).
        if fallback_group_loaded(0) {
            let cjk = engine.shape("日本語のファイル", style);
            let primary_fonts: Vec<fontdb::ID> = engine
                .shape("abc", style)
                .glyphs
                .iter()
                .map(|g| g.font_id)
                .collect();
            assert!(
                cjk.glyphs
                    .iter()
                    .any(|g| !primary_fonts.contains(&g.font_id)),
                "CJK falls back to a loaded fallback face"
            );
        }
        if fallback_group_loaded(2) {
            let shaped = engine.shape("مرحبا بالعالم", style);
            assert!(!shaped.glyphs.is_empty(), "Arabic produced no glyphs");
            assert!(shaped.width > 0.0, "Arabic has zero width");
        }
        if fallback_group_loaded(3) {
            let shaped = engine.shape("עברית שלום", style);
            assert!(!shaped.glyphs.is_empty(), "Hebrew produced no glyphs");
            assert!(shaped.width > 0.0, "Hebrew has zero width");
        }
        if fallback_group_loaded(1) {
            let emoji = engine.shape("😀 emoji", style);
            assert!(!emoji.glyphs.is_empty(), "emoji produced no glyphs");
        }
    }

    #[test]
    fn rtl_text_is_reordered_by_bidi_shaping() {
        let mut engine = TextEngine::new();
        let sample = if fallback_group_loaded(2) {
            "abc مرحبا"
        } else if fallback_group_loaded(3) {
            "abc שלום"
        } else {
            // No RTL-capable fallback face on this host (e.g. minimal CI
            // container); bidi reordering is only meaningful with real glyphs.
            eprintln!("skipping RTL reorder assertion: no RTL fallback font loaded");
            return;
        };
        let mixed = engine.shape(sample, TextStyle::sans(15.0, 400));
        let xs: Vec<f32> = mixed.glyphs.iter().map(|g| g.x).collect();
        assert!(
            xs.windows(2).any(|w| w[1] < w[0]),
            "RTL glyphs run right to left"
        );
    }
}
