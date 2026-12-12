//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once. The clock,
//! latency and duration suites live in moiren-audio-clock; the VAD PCM
//! contract suite lives in moiren-vad-protocol.

mod asio_acceptance;
mod common;
mod process_loopback;
mod virtual_boundary;
