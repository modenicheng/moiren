//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once. The value
//! types carry their behavior tests inline in `src/`; this entry exists so
//! cross-module contract tests have one home as they appear.
