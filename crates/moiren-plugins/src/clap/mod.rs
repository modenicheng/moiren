//! CLAP backend: library entry, host callbacks, and the live instance.
//!
//! Split across submodules: `host_objects` holds the host callback objects
//! and per-thread state, `ports` audio-port discovery, and `instance` the
//! module loading, lifecycle, control/state surface, and realtime process
//! path; `abi` holds the C ABI declarations.
//!
//! The host advertises no extensions (`get_extension` returns null) and the
//! request callbacks are accepted-and-ignored sinks: restart handling is a
//! documented follow-up, not part of the MVP. All FFI happens control-side
//! except `process`, whose plumbing is fully preallocated.

use std::path::Path;

pub mod abi;
pub(crate) mod host_objects;
mod instance;
pub mod ports;

use crate::spec::{PluginBusLayout, PluginDescriptor, PluginError, PluginFormat};
use abi::*;
use host_objects::{ClapHostState, current_thread_tag, host_boxed};
use instance::{OwnedDescriptor, cstr, extension, extension_bytes, load_module};

pub use instance::{ClapTestInstance, constant_mask, input_port_entry};
pub(crate) use instance::{instantiate, instantiate_split};

pub(crate) fn prime_rt_thread_tags() {
    let _ = current_thread_tag();
}

/// Scan every plugin descriptor exposed by a CLAP module.
pub(crate) fn scan_descriptors(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let module = load_module(path)?;
    // SAFETY: the module handle keeps the entry mapped.
    let factory_ptr = unsafe {
        module
            .entry
            .get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
    };
    if factory_ptr.is_null() {
        return Err(PluginError::Entry(
            "clap.plugin-factory not provided by module".into(),
        ));
    }
    // SAFETY: the factory belongs to the module, which stays alive through
    // this function; descriptors are copied out immediately.
    let factory = unsafe { &*(factory_ptr as *const ClapPluginFactory) };
    let mut descriptors = Vec::new();
    for index in 0..factory.plugin_count() {
        let info = factory.plugin_descriptor(index);
        if info.is_null() {
            continue;
        }
        // SAFETY: factory-owned descriptor, copied immediately.
        let owned = unsafe { OwnedDescriptor::read(info) };
        let is_synth = owned.is_instrument();
        descriptors.push(PluginDescriptor {
            format: PluginFormat::Clap,
            path: path.to_path_buf(),
            id: owned.id.clone(),
            name: owned.name.clone(),
            vendor: owned.vendor,
            version: owned.version,
            // The channel counts require instantiation; scanning reports a
            // stereo default and the live descriptor carries the truth.
            input_channels: 2,
            output_channels: 2,
            is_synth,
            has_editor: false,
            categories: owned.features,
            buses: PluginBusLayout::default(),
        });
    }
    Ok(descriptors)
}
