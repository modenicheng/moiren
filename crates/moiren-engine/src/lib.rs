#![deny(unsafe_op_in_unsafe_fn)]
//! Realtime execution, non-RT compilation and managed hosts; transports live outside.
//
// Every module whose subtree contains no `unsafe` carries `#[forbid(unsafe_code)]`
// so new unsafe code there is a compile error, not a review finding. The vetted
// portable-unsafe set is exactly: `buffer::view` (arena slot views),
// `processor::plugin` (host slice lifetimes), `meter::polling` (timer resolution)
// and `threads` (thread ids). Keep those four the only modules without the
// attribute; if one of them ever becomes safe again, forbid it too.
#[forbid(unsafe_code)]
pub mod audio_config;
#[forbid(unsafe_code)]
pub mod boundary;
pub mod buffer;
#[forbid(unsafe_code)]
pub mod compiler;
#[forbid(unsafe_code)]
pub mod control;
#[forbid(unsafe_code)]
pub mod host;
pub mod media;
pub mod meter;
#[forbid(unsafe_code)]
pub mod node;
pub mod processor;
#[forbid(unsafe_code)]
pub mod recorder;
#[forbid(unsafe_code)]
pub mod runtime;
#[forbid(unsafe_code)]
pub mod sample;
#[forbid(unsafe_code)]
pub mod signal;
#[forbid(unsafe_code)]
pub mod spectrum;
#[forbid(unsafe_code)]
#[cfg(test)]
pub(crate) mod test_support;
pub mod threads;
