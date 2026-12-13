//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once.

mod architecture;
mod automatic_startup;
mod common;
mod i18n_ledger;
mod icons_ledger;
mod offline;
mod scanner_cli;
mod service;
mod service_jobs;
mod signal_service;
mod ui_acceptance;
mod ui_lifecycle;
