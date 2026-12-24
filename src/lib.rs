//! ZET Files — native everyday file manager (ZF-04 Lens & Commander).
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
pub mod batch_rename;
pub mod bookmarks;
pub mod collections;
pub mod commands;
pub mod compare;
pub mod duplicates;
pub mod fs;
pub mod icons;
pub mod navigator;
pub mod ops;
pub mod platform;
pub mod power;
pub mod prefs;
pub mod preview;
pub mod recovery;
pub mod render;
pub mod scene;
pub mod session;
pub mod state;
pub mod storage;
pub mod text;
pub mod theme;
pub mod thumbnail;
pub mod ui;
pub mod zf04_bench;
pub mod zf05_bench;
