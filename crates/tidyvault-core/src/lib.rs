//! Tidyvault core: everything that does not need a window.
//! The Tauri app (`src-tauri`) is a thin layer of commands on top of this crate.

pub mod actions;
pub mod archive;
pub mod cache;
pub mod duration;
pub mod fileid;
pub mod filters;
pub mod hash;
pub mod history;
pub mod metadata;
pub mod model;
pub mod organize;
pub mod scan;
pub mod similar;
pub mod visual;
pub mod walk;

pub use cache::Cache;
pub use model::*;
pub use scan::{run_scan, ScanError};
