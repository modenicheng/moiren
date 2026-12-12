//! Integration-test entry point: one binary declares one module per former
//! top-level test file, so CI compiles the suite once.
//!
//! `allocation.rs` is not part of this binary: it textually includes
//! `src/test_alloc.rs`, which installs the process-wide counting allocator,
//! while `registry.rs` embeds its own gate allocator. One binary can define
//! only one `#[global_allocator]`, so `allocation.rs` stays a standalone
//! test target (declared in Cargo.toml) and keeps its counting semantics.

mod common;
mod concurrency;
mod demand;
mod host;
mod latest;
mod lifecycle;
mod registry;
mod stream;
