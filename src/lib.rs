//! ZET Files — native safe file manager (ZF-02 Safe File Operations Engine).
//!
//! Modules are deliberately narrow and independent:
//! - [`ops`]: safe file operation engine, journal, Trash and worker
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
pub mod ops;
pub mod platform;
pub mod prefs;
pub mod render;
pub mod scene;
pub mod state;
pub mod text;
pub mod theme;
pub mod ui;
