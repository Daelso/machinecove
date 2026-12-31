//! MachineCove's file access. Reads game folders and Steam's files, and works out what to change.
//!
//! A [`plan::Plan`] holds the new file contents in memory. Only [`apply`] writes them, with Steam closed
//! and after a backup.

pub mod album;
pub mod apply;
pub mod art;
pub mod backup;
pub mod control;
pub mod cove;
pub mod errand;
pub mod error;
mod files;
mod gog;
pub mod here;
pub mod installs;
#[cfg(test)]
mod journal;
pub mod key;
pub mod launcher;
pub mod library;
pub mod live;
mod lock;
pub mod noted;
pub mod offer;
pub mod plan;
pub mod saves;
pub mod scan;
pub mod settings;
pub mod size;
pub mod steam;
pub mod tree;
pub mod trip;
pub mod update;
pub mod web;

pub use error::{Error, Result};
