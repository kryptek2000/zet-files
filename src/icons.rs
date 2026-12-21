//! Implementation-grade icon assets.
//!
//! Every icon is an original vector SVG stored in `assets/icons/` and embedded
//! at compile time. They are rasterized once per theme into one RGBA atlas:
//! dimensional folder/file/logo marks receive the semantic palette gradients
//! through placeholders, while line icons are drawn white and tinted per use.

use crate::theme::{Palette, Rgb};
use resvg::tiny_skia;
use resvg::usvg;

pub const ICON_ATLAS_WIDTH: u32 = 1024;
pub const ICON_ATLAS_HEIGHT: u32 = 1536;

const LINE_PX: u32 = 128;
const LARGE_PX: u32 = 512;
const LOGO_PX: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconId {
    Home,
    Doc,
    Download,
    Image,
    Music,
    Video,
    Desktop,
    FolderLine,
    Drive,
    Globe,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    ArrowLeft,
    ArrowUp,
    Refresh,
    PanelLeft,
    PanelRight,
    List,
    Alert,
    Lock,
    Symlink,
    X,
    Check,
    Info,
    Grid,
    Eye,
    EyeOff,
    Copy,
    Layers,
    ArrowRight,
    Trash,
    Scissors,
    Clipboard,
    FilePlus,
    FolderPlus,
    Restore,
    Activity,
    Search,
    Plus,
    Star,
    Folder,
    File,
    Logo,
}

const LINE_ICONS: &[(IconId, &str)] = &[
    (IconId::Home, include_str!("../assets/icons/home.svg")),
    (IconId::Doc, include_str!("../assets/icons/doc.svg")),
    (
        IconId::Download,
        include_str!("../assets/icons/download.svg"),
    ),
    (IconId::Image, include_str!("../assets/icons/image.svg")),
    (IconId::Music, include_str!("../assets/icons/music.svg")),
    (IconId::Video, include_str!("../assets/icons/video.svg")),
    (IconId::Desktop, include_str!("../assets/icons/desktop.svg")),
    (
        IconId::FolderLine,
        include_str!("../assets/icons/folder-line.svg"),
    ),
    (IconId::Drive, include_str!("../assets/icons/drive.svg")),
    (IconId::Globe, include_str!("../assets/icons/globe.svg")),
    (
        IconId::ChevronDown,
        include_str!("../assets/icons/chevron-down.svg"),
    ),
    (
        IconId::ChevronUp,
        include_str!("../assets/icons/chevron-up.svg"),
    ),
    (
        IconId::ChevronRight,
        include_str!("../assets/icons/chevron-right.svg"),
    ),
    (
        IconId::ArrowLeft,
        include_str!("../assets/icons/arrow-left.svg"),
    ),
    (
        IconId::ArrowUp,
        include_str!("../assets/icons/arrow-up.svg"),
    ),
    (IconId::Refresh, include_str!("../assets/icons/refresh.svg")),
    (
        IconId::PanelLeft,
        include_str!("../assets/icons/panel-left.svg"),
    ),
    (
        IconId::PanelRight,
        include_str!("../assets/icons/panel-right.svg"),
    ),
    (IconId::List, include_str!("../assets/icons/list.svg")),
    (IconId::Alert, include_str!("../assets/icons/alert.svg")),
    (IconId::Lock, include_str!("../assets/icons/lock.svg")),
    (IconId::Symlink, include_str!("../assets/icons/symlink.svg")),
    (IconId::X, include_str!("../assets/icons/x.svg")),
    (IconId::Check, include_str!("../assets/icons/check.svg")),
    (IconId::Info, include_str!("../assets/icons/info.svg")),
    (IconId::Grid, include_str!("../assets/icons/grid.svg")),
    (IconId::Eye, include_str!("../assets/icons/eye.svg")),
    (IconId::EyeOff, include_str!("../assets/icons/eye-off.svg")),
    (IconId::Copy, include_str!("../assets/icons/copy.svg")),
    (IconId::Layers, include_str!("../assets/icons/layers.svg")),
    (
        IconId::ArrowRight,
        include_str!("../assets/icons/arrow-right.svg"),
    ),
    (IconId::Trash, include_str!("../assets/icons/trash.svg")),
    (
        IconId::Scissors,
        include_str!("../assets/icons/scissors.svg"),
    ),
    (
        IconId::Clipboard,
        include_str!("../assets/icons/clipboard.svg"),
    ),
    (
        IconId::FilePlus,
        include_str!("../assets/icons/file-plus.svg"),
    ),
    (
        IconId::FolderPlus,
        include_str!("../assets/icons/folder-plus.svg"),
    ),
    (IconId::Restore, include_str!("../assets/icons/restore.svg")),
    (
        IconId::Activity,
        include_str!("../assets/icons/activity.svg"),
    ),
    (IconId::Search, include_str!("../assets/icons/search.svg")),
    (IconId::Plus, include_str!("../assets/icons/plus.svg")),
    (IconId::Star, include_str!("../assets/icons/star.svg")),
];

const COLORED_ICONS: &[(IconId, &str, u32)] = &[
    (
        IconId::Folder,
        include_str!("../assets/icons/folder.svg"),
        LARGE_PX,
    ),
    (
        IconId::File,
        include_str!("../assets/icons/file.svg"),
        LARGE_PX,
    ),
    (
        IconId::Logo,
        include_str!("../assets/icons/logo.svg"),
        LOGO_PX,
    ),
];

pub const ICON_COUNT: usize = 44;

pub const ALL_ICONS: [IconId; ICON_COUNT] = [
    IconId::Home,
    IconId::Doc,
    IconId::Download,
    IconId::Image,
    IconId::Music,
    IconId::Video,
    IconId::Desktop,
    IconId::FolderLine,
    IconId::Drive,
    IconId::Globe,
    IconId::ChevronDown,
    IconId::ChevronUp,
    IconId::ChevronRight,
    IconId::ArrowLeft,
    IconId::ArrowUp,
    IconId::ArrowRight,
    IconId::Refresh,
    IconId::PanelLeft,
    IconId::PanelRight,
    IconId::List,
    IconId::Grid,
    IconId::Eye,
    IconId::EyeOff,
    IconId::Copy,
    IconId::Layers,
    IconId::Trash,
    IconId::Scissors,
    IconId::Clipboard,
    IconId::FilePlus,
    IconId::FolderPlus,
    IconId::Restore,
    IconId::Activity,
    IconId::Search,
    IconId::Plus,
    IconId::Star,
    IconId::Alert,
    IconId::Lock,
    IconId::Symlink,
    IconId::X,
    IconId::Check,
    IconId::Info,
    IconId::Folder,
    IconId::File,
    IconId::Logo,
];

impl IconId {
    pub fn index(self) -> usize {
        ALL_ICONS
            .iter()
            .position(|&id| id == self)
            .expect("icon in ALL_ICONS")
    }
}

pub struct IconAtlas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    uvs: [[f32; 4]; ICON_COUNT],
}

impl IconAtlas {
    /// Rasterize every icon with the supplied palette. Icons are straight-alpha
    /// RGBA8 suitable for an sRGB texture with mipmaps.
    pub fn build(palette: &Palette) -> Self {
        let width = ICON_ATLAS_WIDTH as usize;
        let height = ICON_ATLAS_HEIGHT as usize;
        let mut pixels = vec![0u8; width * height * 4];
        let mut uvs = [[0.0f32; 4]; ICON_COUNT];

        let mut record = |id: IconId, x: u32, y: u32, size: u32, rgba: &[u8]| {
            let uv = [
                x as f32 / width as f32,
                y as f32 / height as f32,
                (x + size) as f32 / width as f32,
                (y + size) as f32 / height as f32,
            ];
            uvs[id.index()] = uv;
            let size = size as usize;
            for row in 0..size {
                let src = row * size * 4;
                let dst = ((y as usize + row) * width + x as usize) * 4;
                pixels[dst..dst + size * 4].copy_from_slice(&rgba[src..src + size * 4]);
            }
        };

        // Line icons: 8 per row, 128 px cells.
        for (i, (id, svg)) in LINE_ICONS.iter().enumerate() {
            let col = (i % 8) as u32;
            let row = (i / 8) as u32;
            let x = col * LINE_PX;
            let y = row * LINE_PX;
            let rgba = rasterize(svg, LINE_PX as f32 / 24.0, LINE_PX);
            record(*id, x, y, LINE_PX, &rgba);
        }

        // Dimensional folder + file at 512 px, side by side below the line icons.
        let line_rows = (LINE_ICONS.len() as u32).div_ceil(8);
        let large_y = line_rows * LINE_PX;
        let folder_svg = COLORED_ICONS[0]
            .1
            .replace("{{FOLDER_LIGHT}}", &palette.icon_folder[0].to_hex())
            .replace("{{FOLDER_MID}}", &palette.icon_folder[1].to_hex())
            .replace("{{FOLDER_DARK}}", &palette.icon_folder[2].to_hex());
        let folder_rgba = rasterize(&folder_svg, LARGE_PX as f32 / 64.0, LARGE_PX);
        record(IconId::Folder, 0, large_y, LARGE_PX, &folder_rgba);

        let file_svg = COLORED_ICONS[1]
            .1
            .replace("{{FILE_LIGHT}}", &palette.icon_file[0].to_hex())
            .replace("{{FILE_MID}}", &palette.icon_file[1].to_hex())
            .replace("{{FILE_DARK}}", &palette.icon_file[2].to_hex());
        let file_rgba = rasterize(&file_svg, LARGE_PX as f32 / 64.0, LARGE_PX);
        record(IconId::File, LARGE_PX, large_y, LARGE_PX, &file_rgba);

        // Brand mark at 256 px below the large row.
        let logo_y = large_y + LARGE_PX;
        let logo_rgba = rasterize(COLORED_ICONS[2].1, LOGO_PX as f32 / 64.0, LOGO_PX);
        record(IconId::Logo, 0, logo_y, LOGO_PX, &logo_rgba);

        Self {
            width: ICON_ATLAS_WIDTH,
            height: ICON_ATLAS_HEIGHT,
            pixels,
            uvs,
        }
    }

    pub fn uv(&self, icon: IconId) -> [f32; 4] {
        self.uvs[icon.index()]
    }

    pub fn all_uvs(&self) -> &[[f32; 4]; ICON_COUNT] {
        &self.uvs
    }

    /// Render a single icon at `px` (used for the drag icon).
    pub fn standalone(palette: &Palette, icon: IconId, px: u32) -> Vec<u8> {
        if let Some((_, svg, _)) = COLORED_ICONS.iter().find(|(id, _, _)| *id == icon) {
            let svg = match icon {
                IconId::Folder => svg
                    .replace("{{FOLDER_LIGHT}}", &palette.icon_folder[0].to_hex())
                    .replace("{{FOLDER_MID}}", &palette.icon_folder[1].to_hex())
                    .replace("{{FOLDER_DARK}}", &palette.icon_folder[2].to_hex()),
                IconId::File => svg
                    .replace("{{FILE_LIGHT}}", &palette.icon_file[0].to_hex())
                    .replace("{{FILE_MID}}", &palette.icon_file[1].to_hex())
                    .replace("{{FILE_DARK}}", &palette.icon_file[2].to_hex()),
                _ => (*svg).to_string(),
            };
            return rasterize(&svg, px as f32 / 64.0, px);
        }
        if let Some((_, svg)) = LINE_ICONS.iter().find(|(id, _)| *id == icon) {
            return rasterize(svg, px as f32 / 24.0, px);
        }
        vec![0u8; (px * px * 4) as usize]
    }
}

/// Rasterize an SVG of `view_box` units to `px` square, un-premultiplying to
/// straight-alpha RGBA8. Unknown or invalid SVG yields an empty (transparent)
/// pixmap rather than panicking the UI.
fn rasterize(svg: &str, scale: f32, px: u32) -> Vec<u8> {
    let mut out = vec![0u8; (px * px * 4) as usize];
    let options = usvg::Options::default();
    let resolvers = usvg::Resolvers::default();
    let Ok(tree) = usvg::Tree::from_str(svg, &options, &resolvers) else {
        return out;
    };
    let Some(mut pixmap) = tiny_skia::Pixmap::new(px, px) else {
        return out;
    };
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let src = pixmap.data();
    for (i, chunk) in src.as_chunks::<4>().0.iter().enumerate() {
        let a = chunk[3] as u32;
        let un = |c: u8| {
            ((c as u32 * 255 + a / 2)
                .checked_div(a)
                .unwrap_or(0)
                .min(255)) as u8
        };
        let (r, g, b) = (un(chunk[0]), un(chunk[1]), un(chunk[2]));
        out[i * 4] = r;
        out[i * 4 + 1] = g;
        out[i * 4 + 2] = b;
        out[i * 4 + 3] = a as u8;
    }
    out
}

/// Convenience: semantic tint for a line icon drawn as a badge.
pub fn tint_white() -> Rgb {
    Rgb::new(255, 255, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_contains_visible_pixels_for_every_icon() {
        let palette = Palette::signature_dark();
        let atlas = IconAtlas::build(&palette);
        assert_eq!(
            atlas.pixels.len(),
            (atlas.width * atlas.height * 4) as usize
        );
        for icon in ALL_ICONS {
            let [u0, v0, u1, v1] = atlas.uv(icon);
            assert!(u1 > u0 && v1 > v0, "{icon:?} uv rect");
            let x0 = (u0 * atlas.width as f32).round() as usize;
            let y0 = (v0 * atlas.height as f32).round() as usize;
            let x1 = (u1 * atlas.width as f32).round() as usize;
            let y1 = (v1 * atlas.height as f32).round() as usize;
            let mut non_empty = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * atlas.width as usize + x) * 4;
                    if atlas.pixels[i + 3] > 24 {
                        non_empty += 1;
                    }
                }
            }
            assert!(
                non_empty > 40,
                "{icon:?} rendered only {non_empty} visible pixels"
            );
        }
    }

    #[test]
    fn icon_atlas_tracks_theme_palette() {
        let mut dark = Palette::signature_dark();
        let a = IconAtlas::build(&dark);
        let u = a.uv(IconId::Folder);
        let sample = |atlas: &IconAtlas, uv: [f32; 4]| -> (u8, u8, u8, u8) {
            let x = ((uv[0] + uv[2]) * 0.5 * atlas.width as f32) as usize;
            let y = ((uv[1] + uv[3]) * 0.5 * atlas.height as f32) as usize;
            let i = (y * atlas.width as usize + x) * 4;
            (
                atlas.pixels[i],
                atlas.pixels[i + 1],
                atlas.pixels[i + 2],
                atlas.pixels[i + 3],
            )
        };
        let dark_px = sample(&a, u);
        dark.icon_folder = [
            Rgb::new(255, 0, 0),
            Rgb::new(200, 0, 0),
            Rgb::new(120, 0, 0),
        ];
        let b = IconAtlas::build(&dark);
        let red_px = sample(&b, u);
        assert_eq!(dark_px.3, 255);
        assert_eq!(red_px.3, 255);
        assert_ne!(dark_px, red_px, "folder gradient follows palette");
        assert!(red_px.0 > red_px.2, "red placeholder applied: {red_px:?}");
    }
}
