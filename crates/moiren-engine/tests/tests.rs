//! Merged integration-test entry for moiren-engine: a single binary whose
//! module tree gathers every former per-binary target, so shared helpers
//! compile once and every test name carries its module prefix.

mod audio_config;
mod buffer;
mod common;
mod compiler;
mod host;
mod io;
mod runtime;
