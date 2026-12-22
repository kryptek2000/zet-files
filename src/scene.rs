//! Resolution-independent display list produced by the UI layer and consumed
//! by the wgpu renderer. Coordinates are logical pixels; the renderer scales
//! them by the current Wayland output scale.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::icons::IconId;
use crate::text::ShapedText;
use crate::theme::Rgb;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn center_y(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    pub fn inset_x(self, dx: f32) -> Self {
        self.inset(dx, 0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub rgb: Rgb,
    pub a: f32,
}

impl Rgba {
    pub const fn opaque(rgb: Rgb) -> Self {
        Self { rgb, a: 1.0 }
    }

    pub const fn new(rgb: Rgb, a: f32) -> Self {
        Self { rgb, a }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Solid(Rgba),
    Horizontal(Rgba, Rgba),
    Vertical(Rgba, Rgba),
}

impl Fill {
    /// `(color1, color2, gradient_mode)` where 0 = solid, 1 = horizontal,
    /// 2 = vertical.
    pub fn unpack(self) -> (Rgba, Rgba, u8) {
        match self {
            Fill::Solid(c) => (c, c, 0),
            Fill::Horizontal(a, b) => (a, b, 1),
            Fill::Vertical(a, b) => (a, b, 2),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RectPrim {
    pub rect: Rect,
    pub radius: f32,
    pub fill: Fill,
    pub border_color: Rgba,
    pub border_width: f32,
    pub glow_color: Rgba,
    pub glow_size: f32,
}

impl RectPrim {
    pub fn solid(rect: Rect, radius: f32, color: Rgb) -> Self {
        Self::filled(rect, radius, Fill::Solid(Rgba::opaque(color)))
    }

    pub fn filled(rect: Rect, radius: f32, fill: Fill) -> Self {
        Self {
            rect,
            radius,
            fill,
            border_color: Rgba::new(Rgb::new(0, 0, 0), 0.0),
            border_width: 0.0,
            glow_color: Rgba::new(Rgb::new(0, 0, 0), 0.0),
            glow_size: 0.0,
        }
    }

    pub fn horizontal(rect: Rect, radius: f32, left: Rgb, right: Rgb) -> Self {
        Self::filled(
            rect,
            radius,
            Fill::Horizontal(Rgba::opaque(left), Rgba::opaque(right)),
        )
    }

    pub fn vertical(rect: Rect, radius: f32, top: Rgb, bottom: Rgb) -> Self {
        Self::filled(
            rect,
            radius,
            Fill::Vertical(Rgba::opaque(top), Rgba::opaque(bottom)),
        )
    }

    pub fn border(mut self, width: f32, color: Rgb) -> Self {
        self.border_width = width;
        self.border_color = Rgba::opaque(color);
        self
    }

    pub fn border_rgba(mut self, width: f32, color: Rgba) -> Self {
        self.border_width = width;
        self.border_color = color;
        self
    }

    pub fn glow(mut self, size: f32, color: Rgb, alpha: f32) -> Self {
        self.glow_size = size;
        self.glow_color = Rgba::new(color, alpha);
        self
    }

    pub fn fill_alpha(mut self, alpha: f32) -> Self {
        self.fill = match self.fill {
            Fill::Solid(c) => Fill::Solid(Rgba::new(c.rgb, c.a * alpha)),
            Fill::Horizontal(a, b) => {
                Fill::Horizontal(Rgba::new(a.rgb, a.a * alpha), Rgba::new(b.rgb, b.a * alpha))
            }
            Fill::Vertical(a, b) => {
                Fill::Vertical(Rgba::new(a.rgb, a.a * alpha), Rgba::new(b.rgb, b.a * alpha))
            }
        };
        self
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IconPrim {
    pub rect: Rect,
    pub icon: IconId,
    pub tint: Rgba,
}

/// Decoded RGBA8 image ready for upload as a renderer texture. Identity is
/// the monotonic `id`; replacement images always get a new id so cached GPU
/// textures cannot alias stale content.
pub struct ImageTexture {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for ImageTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageTexture")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.len())
            .finish()
    }
}

impl ImageTexture {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            width,
            height,
            rgba,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImagePrim {
    pub rect: Rect,
    pub clip: Option<Rect>,
    pub image: Arc<ImageTexture>,
    pub opacity: f32,
}

#[derive(Debug, Clone)]
pub struct TextPrim {
    pub shaped: Arc<ShapedText>,
    pub x: f32,
    pub y: f32,
    pub color: Rgba,
    /// Optional logical-pixel clip rectangle (used for editable path text).
    pub clip: Option<Rect>,
}

#[derive(Debug, Default)]
pub struct Layer {
    pub rects: Vec<RectPrim>,
    pub icons: Vec<IconPrim>,
    pub images: Vec<ImagePrim>,
    pub texts: Vec<TextPrim>,
}

impl Layer {
    pub fn rect(&mut self, rect: RectPrim) -> &mut Self {
        self.rects.push(rect);
        self
    }

    pub fn icon(&mut self, rect: Rect, icon: IconId, tint: Rgba) -> &mut Self {
        self.icons.push(IconPrim { rect, icon, tint });
        self
    }

    pub fn image(
        &mut self,
        rect: Rect,
        image: Arc<ImageTexture>,
        clip: Option<Rect>,
        opacity: f32,
    ) -> &mut Self {
        self.images.push(ImagePrim {
            rect,
            clip,
            image,
            opacity,
        });
        self
    }

    pub fn text(&mut self, shaped: Arc<ShapedText>, x: f32, y: f32, color: Rgba) -> &mut Self {
        self.texts.push(TextPrim {
            shaped,
            x,
            y,
            color,
            clip: None,
        });
        self
    }

    pub fn text_clipped(
        &mut self,
        shaped: Arc<ShapedText>,
        x: f32,
        y: f32,
        color: Rgba,
        clip: Rect,
    ) -> &mut Self {
        self.texts.push(TextPrim {
            shaped,
            x,
            y,
            color,
            clip: Some(clip),
        });
        self
    }
}

pub struct Scene {
    pub backdrop: [Rgb; 4],
    /// Strength of the three soft backdrop glows (lower in light themes).
    pub backdrop_intensity: f32,
    pub layers: Vec<Layer>,
}

impl Scene {
    pub fn new(backdrop: [Rgb; 4]) -> Self {
        Self {
            backdrop,
            backdrop_intensity: 0.75,
            layers: vec![Layer::default()],
        }
    }

    pub fn current(&mut self) -> &mut Layer {
        self.layers.last_mut().expect("scene has a base layer")
    }

    /// Begin a new z-layer for overlays (drawers, transient indicators).
    pub fn push_layer(&mut self) -> &mut Layer {
        self.layers.push(Layer::default());
        self.layers.last_mut().expect("layer just pushed")
    }

    pub fn clear(&mut self) {
        self.layers.clear();
        self.layers.push(Layer::default());
    }
}
