//! Tamriel: bulk Skyrim SE/AE mod downloader and MO2 helper.

pub mod api;
pub mod bodyslide;
pub mod browser;
pub mod bsa;
pub mod cdp;
pub mod collections;
pub mod config;
pub mod diagnose;
pub mod downloader;
pub mod fomod;
pub mod ini;
pub mod installer;
pub mod ltr;
pub mod mo2tools;
pub mod nexus_api;
pub mod parser;
pub mod persistence;
pub mod report;
pub mod requirements;
pub mod scorer;
pub mod search;
pub mod semantic;
pub mod skse;
pub mod skyrim;
pub mod tabs;
pub mod tiebreaker;
pub mod training;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors are messages shown to the user, so plain text is all they carry.
pub type Res<T> = Result<T, String>;
