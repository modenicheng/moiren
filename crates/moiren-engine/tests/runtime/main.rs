//! Runtime integration tests share one allocator so allocation accounting stays
//! thread-local while graph, boundary IO, and automation coverage can evolve apart.
mod allocation;
mod automation;
#[path = "../common/mod.rs"]
mod common;
mod graph;
mod io;
// Loads a native cdylib fixture; incompatible with Miri's process model.
#[cfg(not(miri))]
mod plugin;
// In-process fake instances: the synchronous reuse cases run in CI's Miri
// matrix; the wall-clock host pipelines (the three-step chain and the
// over-wide reservation gate) are skipped there (see the module docs).
mod plugin_reuse;
mod plugin_sidechain;
mod sidechain_alloc;
mod sidechain_reuse;
mod signals;
mod support;
mod swap;
mod update;
