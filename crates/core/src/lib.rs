//! MachineCove's pure logic. Nothing in this crate opens a file or uses the network.

pub mod appid;
pub mod appinfo;
pub mod bvdf;
pub mod compat;
pub mod detect;
pub mod error;
pub mod gog;
pub mod launch;
pub mod names;
pub mod pe;
pub mod saves;
pub mod shortcuts;
pub mod title;
pub mod tvdf;

pub use error::{Error, Result};
