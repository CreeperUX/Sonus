//! Pure-Rust music library tag reader, metadata mapper, persistent ID engine, directory walker,
//! read-only Navidrome DB comparison tool (`sonus-server scan-compare`, `inspect-tags`), and the full scan written
//! into a copy of Go's database (`scan-copy`, `scan`, `scan-compare-copies`; step 7b).
//!
//! No C libraries and no FFmpeg are used for tag reading.

pub mod album;
pub mod cli;
pub mod compare;
pub mod config;
pub mod control;
pub mod copydb;
pub mod criteria;
pub mod dbcompare;
pub mod gojson;
pub mod gorow;
pub mod live;
pub mod lyrics;
pub mod mappings;
pub mod metadata;
pub mod playlists;
pub mod scancmd;
pub mod tags;
pub mod tempdb;
pub mod text;
pub mod walk;
pub mod watchcmd;
pub mod watcher;
pub mod write;
