//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once.

// The shared moiren_i18n::t! expansion resolves crate::_rust_i18n_try_translate
// in the crate that invokes it, so this test binary carries the same one-line
// shim as the library root (see moiren-i18n/src/lib.rs for the contract).
#[doc(hidden)]
use moiren_app::i18n::_rust_i18n_try_translate;

mod architecture;
mod automatic_startup;
mod common;
mod generated_assets;
mod i18n_contract;
mod i18n_ledger;
mod icons_ledger;
mod offline;
mod scanner_cli;
mod service;
mod service_jobs;
mod signal_service;
mod ui_acceptance;
mod ui_lifecycle;
