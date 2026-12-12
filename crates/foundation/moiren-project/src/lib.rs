//! Portable project and preference persistence, called on the control side.
//!
//! Documents contain candidate configuration and presentation state. Loading a
//! project never starts audio or changes the service's active session.
//!
//! The persisted values live in `moiren-app-model`; this crate owns the
//! document formats, their versioning and validation, the on-disk storage,
//! the startup document assembly, and the diagnostics log path convention
//! (the per-user preferences directory is the single directory fact source).
#![forbid(unsafe_code)]

mod exports;
mod graph;
mod meter;
mod model;
mod startup;
mod storage;
mod window;

pub mod logging;

pub use exports::*;
pub use graph::*;
pub use meter::*;
pub use model::*;
pub use startup::*;
pub use storage::*;
pub use window::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v2_tests;
