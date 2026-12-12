//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once. The clock,
//! latency and duration suites live in moiren-audio-clock now.

mod asio_acceptance;
mod common;
mod process_loopback;
mod vad_pcm_bridge;
mod virtual_boundary;
