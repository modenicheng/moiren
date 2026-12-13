//! Shared integration-test scaffolding for moiren-windows-audio.
//!
//! The single `tests/tests.rs` binary compiles this module once — the
//! rt-check harness, moiren-audio-clock and moiren-vad-protocol include
//! `alloc_guard.rs` directly via `#[path]` because they live in separate
//! crates and a `#[global_allocator]` exists per binary.
pub mod alloc_guard;

// Individual test suites use a subset of the re-exported helpers.
#[allow(unused_imports)]
pub use alloc_guard::assert_allocates_nothing;
