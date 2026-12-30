//! MachineCove's file access. Reads game folders and Steam's files, and works out what to change.
//!
//! Nothing here writes to Steam yet: a [`plan::Plan`] holds the new file contents in memory.

pub mod error;
pub mod library;
pub mod plan;
pub mod scan;
pub mod steam;

pub use error::{Error, Result};
