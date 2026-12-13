//! Shared integration-test scaffolding for moiren-vad-protocol.
//!
//! Every test binary (and the rt-check harness, which pulls the same file in
//! via `#[path]`) compiles its own copy of the counting allocator because a
//! `#[global_allocator]` exists per binary.
#[path = "../../../../moiren-windows-audio/tests/common/alloc_guard.rs"]
pub mod alloc_guard;

// Individual test suites use a subset of the re-exported helpers.
#[allow(unused_imports)]
pub use alloc_guard::assert_allocates_nothing;
