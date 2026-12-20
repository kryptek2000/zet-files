//! ZET Files — native read-only explorer (ZF-01 Native Explorer).
//!
//! Modules are deliberately narrow and independent:
//! - [`fs`]: raw-byte path identity, metadata, sorting, places, bounded scans
//! - [`prefs`]: application-owned UI preferences (`config.toml`)
//! - [`theme`]: read-only Omarchy palette adapter with Signature fallback
//! - [`text`], [`scene`], [`icons`], [`render`]: native wgpu presentation
//! - [`state`], [`ui`]: navigation/history/selection/menu model, list+grid
//!   responsive layout and scene builder
//! - [`app`]: winit event loop, input, clipboard and drag-and-drop
//! - [`platform`]: accessibility tree, bounded payloads and diagnostics

pub mod app;
pub mod fs;
pub mod icons;
pub mod platform;
pub mod prefs;
pub mod render;
pub mod scene;
pub mod state;
pub mod text;
pub mod theme;
pub mod ui;
