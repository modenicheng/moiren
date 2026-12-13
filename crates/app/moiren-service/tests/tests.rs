//! Public service contracts, built as a single integration binary.
#![forbid(unsafe_code)]

use moiren_service::service::ServiceRuntime;
mod automatic_startup;
mod common;
#[path = "../src/test_harness.rs"]
pub mod harness;
mod service;
mod service_jobs;
mod signal_service;
