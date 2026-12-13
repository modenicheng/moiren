//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once. The host
//! carries its behavior tests inline in `src/`; this entry exists so
//! cross-crate contract tests have one home as they appear.
