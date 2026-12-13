//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once.

mod clock_age;
mod clock_bridge;
mod clock_control;
mod clock_faults;
mod clock_rate;
mod clock_startup;
mod clock_timing;
mod common;
mod duration;
mod latency;
mod latency_budget;
