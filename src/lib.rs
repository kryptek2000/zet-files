//! ZET Files — native read-only foundation (ZF-00B).
//!
//! Modules are deliberately narrow and independent:
//! - [`fs`]: raw-byte path identity, metadata, sorting, places, bounded scans
//! - [`theme`]: read-only Omarchy palette adapter with Signature fallback
//! - [`text`], [`scene`], [`icons`], [`render`]: native wgpu presentation
//! - [`state`], [`ui`]: navigation model, responsive layout, scene builder
//! - [`app`]: winit event loop, input, clipboard and drag-and-drop
//! - [`platform`]: accessibility tree and diagnostics

pub mod app;
pub mod fs;
pub mod icons;
pub mod platform;
pub mod render;
pub mod scene;
pub mod state;
pub mod text;
pub mod theme;
pub mod ui;
