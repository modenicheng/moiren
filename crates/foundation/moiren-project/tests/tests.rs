//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once. The document
//! format's behavior tests live inline in `src/` (tests.rs, v2_tests.rs);
//! this entry exists so cross-module contract tests have one home as they
//! appear.
