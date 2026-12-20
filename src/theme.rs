//! Read-only Omarchy theme adapter with a safe Signature fallback.
//!
//! Reads `colors.toml` from the active Omarchy theme directory (never writes
//! to it), validates the palette, and maps it onto semantic ZET Files design
//! tokens. Missing, incomplete or malformed themes fall back to the
//! owner-approved Signature dark palette so the interface can never render
//! with unreadable or missing colors. Light themes are derived with explicit
//! WCAG contrast floors.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

pub const WHITE: Rgb = Rgb::new(255, 255, 255);
pub const BLACK: Rgb = Rgb::new(0, 0, 0);

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_u32(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as u8,
            g: ((hex >> 8) & 0xff) as u8,
            b: (hex & 0xff) as u8,
        }
    }

    /// Parse `#rgb` or `#rrggbb` (alpha suffixes are rejected on purpose: a
    /// translucent theme color would make contrast unpredictable).
    pub fn from_hex(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Self { r, g, b })
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self { r, g, b })
            }
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Linear interpolation in sRGB bytes; `t` is the weight of `other`.
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let ch = |a: u8, b: u8| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgb::new(
            ch(self.r, other.r),
            ch(self.g, other.g),
            ch(self.b, other.b),
        )
    }

    pub fn lighten(self, t: f32) -> Rgb {
        self.mix(WHITE, t)
    }

    pub fn darken(self, t: f32) -> Rgb {
        self.mix(BLACK, t)
    }

    fn channel_linear(c: u8) -> f32 {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG 2.x relative luminance.
    pub fn relative_luminance(self) -> f32 {
        0.2126 * Self::channel_linear(self.r)
            + 0.7152 * Self::channel_linear(self.g)
            + 0.0722 * Self::channel_linear(self.b)
    }

    /// WCAG contrast ratio in `[1, 21]`.
    pub fn contrast(self, other: Rgb) -> f32 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Move this color toward black or white (whichever has more headroom
    /// against `bg`) until `minimum` contrast is met. Returns the original
    /// color when it already meets the floor.
    pub fn ensure_contrast(self, bg: Rgb, minimum: f32) -> Rgb {
        if self.contrast(bg) >= minimum {
            return self;
        }
        let target = if BLACK.contrast(bg) >= WHITE.contrast(bg) {
            BLACK
        } else {
            WHITE
        };
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.mix(target, mid).contrast(bg) >= minimum {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        self.mix(target, hi)
    }

    /// Convert an sRGB byte color to linear floats for the GPU pipeline.
    pub fn to_linear(self) -> [f32; 3] {
        [
            Self::channel_linear(self.r),
            Self::channel_linear(self.g),
            Self::channel_linear(self.b),
        ]
    }

    /// Linear RGBA (alpha given explicitly).
    pub fn to_linear_rgba(self, alpha: f32) -> [f32; 4] {
        let [r, g, b] = self.to_linear();
        [r, g, b, alpha]
    }
}

/// Convert an sRGB color to hue (degrees), saturation and lightness in `[0,1]`.
fn rgb_to_hsl(c: Rgb) -> (f32, f32, f32) {
    let r = c.r as f32 / 255.0;
    let g = c.g as f32 / 255.0;
    let b = c.b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> Rgb {
    let h = h.rem_euclid(360.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    let ch = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb::new(ch(r1), ch(g1), ch(b1))
}

fn color_distance(a: Rgb, b: Rgb) -> i32 {
    (a.r as i32 - b.r as i32).abs()
        + (a.g as i32 - b.g as i32).abs()
        + (a.b as i32 - b.b as i32).abs()
}

// ---------------------------------------------------------------------------
// Omarchy colors.toml
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmarchyTheme {
    pub mode: ThemeMode,
    pub accent: Rgb,
    pub selection: Rgb,
    pub muted: Rgb,
    pub background: Rgb,
    pub dark_background: Rgb,
    pub darker_background: Rgb,
    pub lighter_background: Rgb,
    pub foreground: Rgb,
    pub dark_foreground: Rgb,
    pub light_foreground: Rgb,
    pub bright_foreground: Rgb,
    pub red: Rgb,
    pub yellow: Rgb,
    pub green: Rgb,
    pub cyan: Rgb,
    pub blue: Rgb,
    pub magenta: Rgb,
    pub orange: Option<Rgb>,
    pub brown: Option<Rgb>,
    pub icon_mark: Option<Rgb>,
}

impl OmarchyTheme {
    pub fn from_map(mode: ThemeMode, colors: HashMap<String, Rgb>, is_light: bool) -> Option<Self> {
        let _ = is_light;
        let get = |key: &str| colors.get(key).copied();
        Some(Self {
            mode,
            accent: get("accent")?,
            selection: get("selection")?,
            muted: get("muted")?,
            background: get("background")?,
            dark_background: get("dark_background")?,
            darker_background: get("darker_background")?,
            lighter_background: get("lighter_background")?,
            foreground: get("foreground")?,
            dark_foreground: get("dark_foreground")?,
            light_foreground: get("light_foreground")?,
            bright_foreground: get("bright_foreground")?,
            red: get("red")?,
            yellow: get("yellow")?,
            green: get("green")?,
            cyan: get("cyan")?,
            blue: get("blue")?,
            magenta: get("magenta")?,
            orange: get("orange"),
            brown: get("brown"),
            icon_mark: get("icon_mark"),
        })
    }
}

pub const REQUIRED_COLOR_KEYS: &[&str] = &[
    "accent",
    "selection",
    "muted",
    "background",
    "dark_background",
    "darker_background",
    "lighter_background",
    "foreground",
    "dark_foreground",
    "light_foreground",
    "bright_foreground",
    "red",
    "yellow",
    "green",
    "cyan",
    "blue",
    "magenta",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeError {
    Malformed(String),
    Incomplete(Vec<String>),
    Missing(String),
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ThemeError::Malformed(line) => write!(f, "malformed colors.toml ({line})"),
            ThemeError::Incomplete(keys) => {
                write!(f, "incomplete colors.toml (missing {})", keys.join(", "))
            }
            ThemeError::Missing(path) => write!(f, "theme file not found: {path}"),
        }
    }
}

/// Extract the value token from `key = value # comment`, honoring quotes.
fn split_value(raw: &str) -> Result<&str, ThemeError> {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix('"') {
        let end = rest
            .find('"')
            .ok_or_else(|| ThemeError::Malformed("unterminated quoted value".to_string()))?;
        let after = rest[end + 1..].trim();
        if !after.is_empty() && !after.starts_with('#') {
            return Err(ThemeError::Malformed(
                "trailing characters after quoted value".to_string(),
            ));
        }
        Ok(&rest[..end])
    } else if let Some(rest) = raw.strip_prefix('\'') {
        let end = rest
            .find('\'')
            .ok_or_else(|| ThemeError::Malformed("unterminated quoted value".to_string()))?;
        Ok(&rest[..end])
    } else {
        // Bare value: the first whitespace-delimited token. A leading `#`
        // belongs to a hex color, while a later `#` starts a comment.
        let end = raw.find(char::is_whitespace).unwrap_or(raw.len());
        Ok(&raw[..end])
    }
}

/// Parse an Omarchy `colors.toml` file. Values may be quoted, bare, or have
/// a trailing comment. Unknown keys are ignored; required keys must be valid.
pub fn parse_colors_toml(text: &str) -> Result<OmarchyTheme, ThemeError> {
    let mut mode: Option<ThemeMode> = None;
    let mut colors = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(ThemeError::Malformed(format!(
                "line {}: expected key = value",
                index + 1
            )));
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(ThemeError::Malformed(format!(
                "line {}: invalid key",
                index + 1
            )));
        }
        let value = split_value(value).map_err(|err| match err {
            ThemeError::Malformed(msg) => {
                ThemeError::Malformed(format!("line {}: {msg}", index + 1))
            }
            other => other,
        })?;
        if key == "mode" {
            mode = match value.trim() {
                "dark" => Some(ThemeMode::Dark),
                "light" => Some(ThemeMode::Light),
                other => {
                    return Err(ThemeError::Malformed(format!(
                        "line {}: unsupported mode {other:?}",
                        index + 1
                    )));
                }
            };
            continue;
        }
        let known = REQUIRED_COLOR_KEYS.contains(&key)
            || matches!(key, "orange" | "brown" | "icon_mark")
            || key.starts_with("bright_");
        if !known {
            continue;
        }
        let color = Rgb::from_hex(value).ok_or_else(|| {
            ThemeError::Malformed(format!(
                "line {}: invalid color for {key}: {value:?}",
                index + 1
            ))
        })?;
        colors.insert(key.to_string(), color);
    }
    let mode = mode.ok_or_else(|| ThemeError::Incomplete(vec!["mode".to_string()]))?;
    let missing: Vec<String> = REQUIRED_COLOR_KEYS
        .iter()
        .filter(|key| !colors.contains_key(**key))
        .map(|key| key.to_string())
        .collect();
    if !missing.is_empty() {
        return Err(ThemeError::Incomplete(missing));
    }
    let is_light = mode == ThemeMode::Light;
    OmarchyTheme::from_map(mode, colors, is_light)
        .ok_or_else(|| ThemeError::Incomplete(vec!["required palette".to_string()]))
}

// ---------------------------------------------------------------------------
// Semantic palette
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub is_light: bool,
    /// Backdrop base plus three soft glow tints (accent, secondary, teal).
    pub backdrop: [Rgb; 4],
    pub window_bg: Rgb,
    pub panel: Rgb,
    pub panel_bottom: Rgb,
    pub panel_border: Rgb,
    pub panel_border_strong: Rgb,
    pub chip: Rgb,
    pub button: Rgb,
    pub button_hover: Rgb,
    pub text: Rgb,
    pub text_secondary: Rgb,
    pub text_muted: Rgb,
    pub text_faint: Rgb,
    pub accent: Rgb,
    pub accent_bright: Rgb,
    pub accent_secondary: Rgb,
    pub accent_teal: Rgb,
    pub on_accent: Rgb,
    pub selection_left: Rgb,
    pub selection_right: Rgb,
    pub selection_border: Rgb,
    pub selection_text: Rgb,
    pub selection_glow: Rgb,
    pub row_hover: Rgb,
    pub row_separator: Rgb,
    pub focus_ring: Rgb,
    pub error: Rgb,
    pub warning: Rgb,
    pub success: Rgb,
    pub scrollbar: Rgb,
    pub scrollbar_hover: Rgb,
    pub shadow: Rgb,
    pub overlay_scrim: Rgb,
    pub status_bg: Rgb,
    pub icon_folder: [Rgb; 3],
    pub icon_file: [Rgb; 3],
    pub icon_line: Rgb,
}

impl Palette {
    /// Owner-approved Signature dark palette used when no valid Omarchy theme
    /// is available (and as the visual reference baseline).
    pub fn signature_dark() -> Self {
        let panel = Rgb::from_u32(0x0b1328);
        Self {
            is_light: false,
            backdrop: [
                Rgb::from_u32(0x070d1b),
                Rgb::from_u32(0x142a66),
                Rgb::from_u32(0x2c1c68),
                Rgb::from_u32(0x0a3a4c),
            ],
            window_bg: Rgb::from_u32(0x070d1b),
            panel,
            panel_bottom: Rgb::from_u32(0x080f22),
            panel_border: Rgb::from_u32(0x24335c),
            panel_border_strong: Rgb::from_u32(0x3b4f86),
            chip: Rgb::from_u32(0x0d1631),
            button: Rgb::from_u32(0x0f1834),
            button_hover: Rgb::from_u32(0x17264c),
            text: Rgb::from_u32(0xeef2ff),
            text_secondary: Rgb::from_u32(0xb9c3e0),
            text_muted: Rgb::from_u32(0x8b97b8),
            text_faint: Rgb::from_u32(0x5a6688),
            accent: Rgb::from_u32(0x5b7cff),
            accent_bright: Rgb::from_u32(0x6f8dff),
            accent_secondary: Rgb::from_u32(0x8a63ff),
            accent_teal: Rgb::from_u32(0x2cb8c8),
            on_accent: Rgb::from_u32(0xffffff),
            selection_left: Rgb::from_u32(0x13235f),
            selection_right: Rgb::from_u32(0x1b1a68),
            selection_border: Rgb::from_u32(0x4a74ea),
            selection_text: Rgb::from_u32(0xf5f7ff),
            selection_glow: Rgb::from_u32(0x3f66e0),
            row_hover: Rgb::from_u32(0x101a33),
            row_separator: Rgb::from_u32(0x18233f),
            focus_ring: Rgb::from_u32(0x7b97ff),
            error: Rgb::from_u32(0xff6f7f),
            warning: Rgb::from_u32(0xf2c96b),
            success: Rgb::from_u32(0x4fd1a5),
            scrollbar: Rgb::from_u32(0x2c3b63),
            scrollbar_hover: Rgb::from_u32(0x4a5f95),
            shadow: Rgb::from_u32(0x02040c),
            overlay_scrim: Rgb::from_u32(0x02040c),
            status_bg: Rgb::from_u32(0x080f22),
            icon_folder: [
                Rgb::from_u32(0x8ea2ff),
                Rgb::from_u32(0x5b6ef0),
                Rgb::from_u32(0x3433a8),
            ],
            icon_file: [
                Rgb::from_u32(0xa68cff),
                Rgb::from_u32(0x7a63f5),
                Rgb::from_u32(0x3c2fae),
            ],
            icon_line: WHITE,
        }
    }

    pub fn from_omarchy(theme: &OmarchyTheme) -> Self {
        match theme.mode {
            ThemeMode::Dark => Self::from_omarchy_dark(theme),
            ThemeMode::Light => Self::from_omarchy_light(theme),
        }
    }

    fn damp_to_deep_selection(color: Rgb) -> Rgb {
        // Reference selection fills are deep navy/indigo: keep the theme's
        // hue but lower lightness and moderate saturation so white text stays
        // crisp and the highlight never washes out the surface.
        let (h, s, _l) = rgb_to_hsl(color);
        let s2 = (s * 0.72).clamp(0.22, 0.66);
        hsl_to_rgb(h, s2, 0.235)
    }

    fn secondary_accent(theme: &OmarchyTheme) -> Rgb {
        let raw = theme.icon_mark.unwrap_or_else(|| {
            if color_distance(theme.blue, theme.accent) > 40 {
                theme.blue
            } else {
                theme.magenta
            }
        });
        // Keep the blue/violet family coherence of the Signature identity.
        raw.mix(theme.blue, 0.22)
    }

    fn teal_accent(theme: &OmarchyTheme) -> Rgb {
        if color_distance(theme.cyan, theme.accent) > 25 {
            theme.cyan
        } else if color_distance(theme.green, theme.accent) > 25 {
            theme.green
        } else {
            theme.cyan.mix(theme.green, 0.5)
        }
    }

    fn on_color(background: Rgb) -> Rgb {
        if background.contrast(WHITE) >= background.contrast(BLACK) {
            WHITE
        } else {
            BLACK
        }
    }

    fn from_omarchy_dark(t: &OmarchyTheme) -> Self {
        let base = t.darker_background;
        let panel = t.dark_background.mix(t.background, 0.18);
        let panel_bottom = panel.mix(base, 0.30);
        let text = t.foreground.ensure_contrast(panel, 7.0);
        let text_secondary = text.mix(panel, 0.24).ensure_contrast(panel, 4.5);
        let text_muted = text.mix(panel, 0.44).ensure_contrast(panel, 3.6);
        let text_faint = text.mix(panel, 0.66);
        let accent = t.accent.ensure_contrast(panel, 2.6);
        let accent_bright = accent.mix(WHITE, 0.18).ensure_contrast(panel, 3.2);
        let accent_secondary = Self::secondary_accent(t).ensure_contrast(panel, 2.4);
        let accent_teal = Self::teal_accent(t).ensure_contrast(panel, 2.4);
        let selection_left = Self::damp_to_deep_selection(accent).mix(panel, 0.10);
        let selection_right = Self::damp_to_deep_selection(accent_secondary).mix(panel, 0.10);
        let selection_border = accent_bright.ensure_contrast(selection_left, 2.2);
        let selection_text = text
            .mix(WHITE, 0.45)
            .ensure_contrast(selection_left, 7.0)
            .ensure_contrast(selection_right, 7.0);
        let panel_border = panel.mix(t.foreground, 0.14).mix(accent, 0.24);
        let panel_border_strong = panel_border.mix(accent, 0.38);
        let error = t.red.ensure_contrast(panel, 4.5);
        let warning = t.yellow.ensure_contrast(panel, 4.5);
        let success = t.green.ensure_contrast(panel, 4.5);
        Self {
            is_light: false,
            backdrop: [
                base,
                base.mix(accent, 0.34),
                base.mix(accent_secondary, 0.30),
                base.mix(accent_teal, 0.26),
            ],
            window_bg: base,
            panel,
            panel_bottom,
            panel_border,
            panel_border_strong,
            chip: panel.mix(t.background, 0.45),
            button: panel.mix(t.foreground, 0.05),
            button_hover: panel.mix(accent, 0.20),
            text,
            text_secondary,
            text_muted,
            text_faint,
            accent,
            accent_bright,
            accent_secondary,
            accent_teal,
            on_accent: Self::on_color(accent),
            selection_left,
            selection_right,
            selection_border,
            selection_text,
            selection_glow: selection_border,
            row_hover: panel.mix(t.foreground, 0.055),
            row_separator: panel.mix(t.foreground, 0.10),
            focus_ring: accent_bright,
            error,
            warning,
            success,
            scrollbar: panel.mix(t.foreground, 0.22),
            scrollbar_hover: accent,
            shadow: base.mix(BLACK, 0.55),
            overlay_scrim: base.mix(BLACK, 0.35),
            status_bg: panel_bottom,
            icon_folder: [accent.mix(WHITE, 0.45), accent, accent.mix(base, 0.45)],
            icon_file: [
                accent_secondary.mix(WHITE, 0.42),
                accent_secondary,
                accent_secondary.mix(base, 0.50),
            ],
            icon_line: WHITE,
        }
    }

    fn from_omarchy_light(t: &OmarchyTheme) -> Self {
        let base = t.background;
        let panel = base.mix(WHITE, 0.62);
        let panel_bottom = panel.mix(base, 0.35);
        let text = t.foreground.ensure_contrast(panel, 7.0);
        let text_secondary = text.mix(panel, 0.22).ensure_contrast(panel, 4.5);
        let text_muted = text.mix(panel, 0.42).ensure_contrast(panel, 3.6);
        let text_faint = text.mix(panel, 0.64);
        let accent = t.accent.ensure_contrast(panel, 3.2);
        let accent_bright = accent.darken(0.10).ensure_contrast(panel, 3.5);
        let accent_secondary = Self::secondary_accent(t).ensure_contrast(panel, 3.0);
        let accent_teal = Self::teal_accent(t).ensure_contrast(panel, 3.0);
        let selection_left = panel.mix(accent, 0.16);
        let selection_right = panel.mix(accent_secondary, 0.14);
        let selection_border = accent_bright.ensure_contrast(selection_left, 2.2);
        let selection_text = text
            .ensure_contrast(selection_left, 7.0)
            .ensure_contrast(selection_right, 7.0);
        let panel_border = panel.mix(t.selection, 0.60);
        let panel_border_strong = panel_border.mix(accent, 0.35);
        let error = t.red.ensure_contrast(panel, 4.5);
        let warning = t.yellow.ensure_contrast(panel, 4.5);
        let success = t.green.ensure_contrast(panel, 4.5);
        Self {
            is_light: true,
            backdrop: [
                base,
                base.mix(accent, 0.10),
                base.mix(accent_secondary, 0.08),
                base.mix(accent_teal, 0.08),
            ],
            window_bg: base,
            panel,
            panel_bottom,
            panel_border,
            panel_border_strong,
            chip: panel.mix(base, 0.55),
            button: panel.mix(base, 0.40),
            button_hover: panel.mix(accent, 0.14),
            text,
            text_secondary,
            text_muted,
            text_faint,
            accent,
            accent_bright,
            accent_secondary,
            accent_teal,
            on_accent: Self::on_color(accent),
            selection_left,
            selection_right,
            selection_border,
            selection_text,
            selection_glow: selection_border,
            row_hover: panel.mix(accent, 0.07),
            row_separator: panel.mix(t.foreground, 0.10),
            focus_ring: accent,
            error,
            warning,
            success,
            scrollbar: base.mix(t.foreground, 0.25),
            scrollbar_hover: accent,
            shadow: Rgb::from_u32(0x1b2233),
            overlay_scrim: Rgb::from_u32(0x2b3147),
            status_bg: panel_bottom,
            icon_folder: [accent.mix(WHITE, 0.32), accent, accent.darken(0.24)],
            icon_file: [
                accent_secondary.mix(WHITE, 0.30),
                accent_secondary,
                accent_secondary.darken(0.24),
            ],
            icon_line: WHITE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeOrigin {
    Omarchy { name: String, dir: PathBuf },
    Fallback { reason: String },
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub palette: Palette,
    pub origin: ThemeOrigin,
}

impl Theme {
    pub fn fallback(reason: impl Into<String>) -> Self {
        Self {
            palette: Palette::signature_dark(),
            origin: ThemeOrigin::Fallback {
                reason: reason.into(),
            },
        }
    }

    /// Short label for the status bar / diagnostics.
    pub fn label(&self) -> String {
        match &self.origin {
            ThemeOrigin::Omarchy { name, .. } => name.clone(),
            ThemeOrigin::Fallback { .. } => "Signature fallback".to_string(),
        }
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self.origin, ThemeOrigin::Fallback { .. })
    }

    pub fn origin_detail(&self) -> String {
        match &self.origin {
            ThemeOrigin::Omarchy { name, dir } => {
                format!("Omarchy theme {name} ({})", dir.display())
            }
            ThemeOrigin::Fallback { reason } => format!("Signature fallback: {reason}"),
        }
    }
}

/// Resolve the active theme directory. `ZET_FILES_THEME_DIR` is a read-only
/// diagnostic override used by tests and captures; when unset the adapter
/// reads Omarchy's own state symlink.
pub fn resolve_theme_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ZET_FILES_THEME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/state"));
    state_home.join("omarchy/current/theme")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn theme_name_for(theme_dir: &Path, explicit_name: Option<&str>) -> String {
    if let Some(name) = explicit_name.map(str::trim).filter(|n| !n.is_empty()) {
        return name.to_string();
    }
    // Omarchy stores the current theme name beside the `theme` symlink:
    // `~/.local/state/omarchy/current/theme.name` and `.../theme/`.
    if let Some(current_dir) = theme_dir.parent()
        && let Ok(name) = std::fs::read_to_string(current_dir.join("theme.name"))
    {
        let name = name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    theme_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "omarchy".to_string())
}

/// Load and validate the theme in `theme_dir`, falling back safely.
pub fn load_theme_from_dir(theme_dir: &Path) -> Theme {
    load_theme_from_dir_named(theme_dir, None)
}

pub fn load_theme_from_dir_named(theme_dir: &Path, explicit_name: Option<&str>) -> Theme {
    let colors_path = theme_dir.join("colors.toml");
    let text = match std::fs::read_to_string(&colors_path) {
        Ok(text) => text,
        Err(err) => {
            return Theme::fallback(format!("{}: {}", colors_path.display(), err));
        }
    };
    match parse_colors_toml(&text) {
        Ok(parsed) => Theme {
            palette: Palette::from_omarchy(&parsed),
            origin: ThemeOrigin::Omarchy {
                name: theme_name_for(theme_dir, explicit_name),
                dir: theme_dir.to_path_buf(),
            },
        },
        Err(err) => Theme::fallback(format!("{}: {err}", colors_path.display())),
    }
}

/// Load the current theme using the standard resolution rules.
pub fn load_current_theme() -> Theme {
    load_theme_from_dir(&resolve_theme_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const SAMPLE_DARK: &str = r##"
mode = "dark"

accent = "#89b4fa"
selection = "#45475a"
muted = "#585b70"

background = "#1e1e2e"
dark_background = "#161622"
darker_background = "#101019"
lighter_background = "#313244"

foreground = "#cdd6f4"
dark_foreground = "#6c7086"
light_foreground = "#bac2de"
bright_foreground = "#cdd6f4"

red = "#f38ba8"
yellow = "#f9e2af"
orange = "#f6b6ab"
green = "#a6e3a1"
cyan = "#94e2d5"
blue = "#89b4fa"
magenta = "#f5c2e7"
brown = "#7b5b55"

icon_mark = "#cba6f7"
"##;

    pub(crate) const SAMPLE_LIGHT: &str = r##"
mode = "light"
accent = "#1e66f5" # trailing comment
selection = "#ccd0da"
muted = "#acb0be"
background = "#eff1f5"
dark_background = "#e3e4e8"
darker_background = "#d7d8dc"
lighter_background = "#dce0e8"
foreground = "#4c4f69"
dark_foreground = "#9ca0b0"
light_foreground = "#5c5f77"
bright_foreground = "#4c4f69"
red = "#d20f39"
yellow = "#df8e1d"
green = "#40a02b"
cyan = "#179299"
blue = "#1e66f5"
magenta = "#ea76cb"
icon_mark = "#8839ef"
"##;

    fn sample_dark_bare_and_comments() -> String {
        SAMPLE_DARK
            .lines()
            .map(|line| {
                if let Some((k, v)) = line.split_once('=') {
                    let v = v.trim().trim_matches('"');
                    if v.starts_with('#') {
                        format!("{k}= {v}  # bare hex with comment\n")
                    } else {
                        format!("{line}\n")
                    }
                } else {
                    format!("{line}\n")
                }
            })
            .collect()
    }

    #[test]
    fn parses_quoted_bare_and_commented_colors() {
        let parsed = parse_colors_toml(&sample_dark_bare_and_comments()).expect("parse");
        assert_eq!(parsed.mode, ThemeMode::Dark);
        assert_eq!(parsed.accent, Rgb::from_u32(0x89b4fa));
        assert_eq!(parsed.background, Rgb::from_u32(0x1e1e2e));
        assert_eq!(parsed.icon_mark, Some(Rgb::from_u32(0xcba6f7)));
        let light = parse_colors_toml(SAMPLE_LIGHT).expect("parse light");
        assert_eq!(light.mode, ThemeMode::Light);
        assert_eq!(light.accent, Rgb::from_u32(0x1e66f5));
    }

    #[test]
    fn malformed_and_incomplete_palettes_are_rejected() {
        assert!(matches!(
            parse_colors_toml("mode = \"dark\"\naccent = \"#zzzzzz\"\n"),
            Err(ThemeError::Malformed(_))
        ));
        let missing: String = SAMPLE_DARK
            .lines()
            .filter(|line| !line.starts_with("foreground"))
            .collect::<Vec<_>>()
            .join("\n");
        match parse_colors_toml(&missing) {
            Err(ThemeError::Incomplete(keys)) => assert_eq!(keys, vec!["foreground".to_string()]),
            other => panic!("expected incomplete, got {other:?}"),
        }
        let no_mode: String = SAMPLE_DARK
            .lines()
            .filter(|line| !line.starts_with("mode"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(matches!(
            parse_colors_toml(&no_mode),
            Err(ThemeError::Incomplete(_))
        ));
        assert!(matches!(
            parse_colors_toml("mode = \"neon\"\n"),
            Err(ThemeError::Malformed(_))
        ));
    }

    #[test]
    fn missing_or_broken_theme_falls_back_to_signature() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = load_theme_from_dir(&tmp.path().join("absent"));
        assert!(missing.is_fallback());
        assert_eq!(missing.palette, Palette::signature_dark());
        assert_eq!(missing.label(), "Signature fallback");

        let broken_dir = tmp.path().join("broken");
        std::fs::create_dir_all(&broken_dir).unwrap();
        std::fs::write(
            broken_dir.join("colors.toml"),
            "mode = \"dark\"\naccent = \"nope\"\n",
        )
        .unwrap();
        let broken = load_theme_from_dir(&broken_dir);
        assert!(broken.is_fallback());
        assert_eq!(broken.palette, Palette::signature_dark());

        let incomplete_dir = tmp.path().join("incomplete");
        std::fs::create_dir_all(&incomplete_dir).unwrap();
        std::fs::write(
            incomplete_dir.join("colors.toml"),
            "mode = \"light\"\naccent = \"#ffffff\"\n",
        )
        .unwrap();
        let incomplete = load_theme_from_dir(&incomplete_dir);
        assert!(incomplete.is_fallback());
        assert!(incomplete.origin_detail().contains("incomplete"));
    }

    #[test]
    fn real_theme_file_parses_and_names_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("omarchy/current");
        let theme_dir = state.join("theme");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(theme_dir.join("colors.toml"), SAMPLE_DARK).unwrap();
        std::fs::write(state.join("theme.name"), "catppuccin\n").unwrap();
        let theme = load_theme_from_dir(&theme_dir);
        assert!(!theme.is_fallback());
        assert_eq!(theme.label(), "catppuccin");
        assert!(matches!(theme.origin, ThemeOrigin::Omarchy { .. }));
        assert!(!theme.palette.is_light);
    }

    #[test]
    fn dark_palette_tokens_meet_contrast_floors() {
        let theme = load_theme_from_dir_named(Path::new("/nonexistent"), None);
        assert!(theme.is_fallback());
        let parsed = parse_colors_toml(SAMPLE_DARK).unwrap();
        let p = Palette::from_omarchy(&parsed);
        assert!(!p.is_light);
        assert!(p.text.contrast(p.panel) >= 7.0, "primary text");
        assert!(p.text_secondary.contrast(p.panel) >= 4.5, "secondary text");
        assert!(p.text_muted.contrast(p.panel) >= 3.6, "muted text");
        assert!(
            p.selection_text.contrast(p.selection_right) >= 7.0,
            "selection text"
        );
        assert!(
            p.selection_border.contrast(p.panel) >= 2.0,
            "selection border"
        );
        assert!(p.accent.contrast(p.panel) >= 2.5, "accent visible");
        assert!(p.error.contrast(p.panel) >= 4.5, "error visible");
        // Catppuccin blue accent + mauve icon_mark produce the blue/violet family.
        assert!(p.accent.b > p.accent.r, "blue accent retained");
        assert!(
            p.accent_secondary.b > p.accent_secondary.g,
            "violet secondary"
        );
        // Selection is a deep saturated fill, not a washed-out tint.
        assert!(
            p.selection_left.relative_luminance() < 0.12,
            "deep selection fill"
        );
        assert!(
            p.selection_left.b > p.selection_left.r,
            "left selection stays in accent hue"
        );
        assert!(
            p.selection_right.b > p.selection_right.g,
            "right selection stays violet"
        );
        // Panels are distinguishable from the window backdrop.
        assert_ne!(p.panel, p.window_bg);
    }

    #[test]
    fn light_palette_is_derived_with_readable_contrast() {
        let parsed = parse_colors_toml(SAMPLE_LIGHT).unwrap();
        let p = Palette::from_omarchy(&parsed);
        assert!(p.is_light);
        assert!(
            p.panel.relative_luminance() > 0.7,
            "panel is light: {}",
            p.panel.to_hex()
        );
        assert!(p.window_bg.relative_luminance() > 0.7);
        assert!(p.text.contrast(p.panel) >= 7.0, "primary text");
        assert!(p.text_secondary.contrast(p.panel) >= 4.5, "secondary text");
        assert!(p.text_muted.contrast(p.panel) >= 3.6, "muted text");
        assert!(
            p.selection_text.contrast(p.selection_left) >= 7.0,
            "selection text"
        );
        assert!(
            p.selection_text.contrast(p.selection_right) >= 7.0,
            "selection text on gradient end"
        );
        assert!(
            p.accent.contrast(p.panel) >= 3.0,
            "accent visible on light panel"
        );
        assert!(
            p.selection_border.contrast(p.selection_left) >= 2.0,
            "selection border"
        );
        assert!(p.error.contrast(p.panel) >= 4.5);
        assert!(p.on_accent.contrast(p.accent) >= 3.0);
    }

    #[test]
    fn signature_fallback_contrast_and_identity() {
        let p = Palette::signature_dark();
        assert!(!p.is_light);
        assert!(p.text.contrast(p.panel) >= 10.0);
        assert!(p.selection_text.contrast(p.selection_right) >= 7.0);
        assert!(p.selection_border.contrast(p.panel) >= 3.0);
        assert!(p.accent.contrast(p.panel) >= 3.0);
        assert!(p.accent.b > p.accent.r && p.accent_secondary.r > p.accent_secondary.g);
        assert!(p.error.contrast(p.panel) >= 4.5);
    }

    #[test]
    fn color_parsing_and_mixing_helpers() {
        assert_eq!(Rgb::from_hex("#abc"), Some(Rgb::new(0xaa, 0xbb, 0xcc)));
        assert_eq!(Rgb::from_hex("#1e66f5").unwrap().to_hex(), "#1e66f5");
        assert_eq!(Rgb::from_hex("#12345678"), None);
        assert_eq!(Rgb::from_hex("1e66f5"), None);
        assert!((Rgb::new(0, 0, 0).contrast(Rgb::new(255, 255, 255)) - 21.0).abs() < 1e-3);
        assert_eq!(Rgb::new(128, 128, 128).mix(WHITE, 1.0), WHITE);
        let adjusted = Rgb::new(40, 40, 40).ensure_contrast(Rgb::new(20, 20, 20), 4.5);
        assert!(adjusted.contrast(Rgb::new(20, 20, 20)) >= 4.5);
    }
}
