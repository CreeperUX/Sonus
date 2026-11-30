//! Pure-Rust music library tag reader, metadata mapper, persistent ID engine, directory walker,
//! and read-only Navidrome DB comparison tool (`sonus-server scan-compare`, `inspect-tags`).
//!
//! No C libraries and no FFmpeg are used for tag reading.

pub mod album;
pub mod cli;
pub mod compare;
pub mod config;
pub mod lyrics;
pub mod mappings;
pub mod metadata;
pub mod tags;
pub mod tempdb;
pub mod text;
pub mod walk;
