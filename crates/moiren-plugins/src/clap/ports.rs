//! Read-only CLAP port diagnostics for the design 27 S0 probe
//! (`examples/probe.rs --buses`).
//!
//! Probe entry, not a host path: nothing in the scan, instantiation, or
//! processing code touches this module. It runs the lifecycle prefix of
//! [`instantiate_parts`](super::instantiate_parts) up to an initialized
//! plugin (module → entry.init → factory → host object → `create_plugin` →
//! `plugin.init`), reads the `clap.audio-ports` tables for both directions
//! plus the main-flag positions (design 27 hypothesis A-3), and tears the
//! plugin and host objects down again — the plugin is never activated.
//! S4 will replace this with real port discovery.

use std::{
    ffi::CString,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64},
    },
};

use crate::{guard::guarded, spec::PluginError};

use super::abi::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_EXT_AUDIO_PORTS_ACTIVATION, CLAP_NAME_SIZE,
    ClapAudioPortInfo, ClapAudioPorts, ClapPlugin,
};

/// One audio port as reported by the initialized plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortReport {
    /// `"in"` or `"out"`.
    pub direction: &'static str,
    /// Port index within its direction, as passed to `clap_audio_ports.get`.
    pub index: u32,
    pub id: u32,
    pub name: String,
    pub flags: u32,
    /// `CLAP_AUDIO_PORT_IS_MAIN` is set. The official header requires the
    /// main port at index 0; this field records what the plugin actually
    /// reports (A-3), it does not enforce the rule.
    pub is_main: bool,
    pub channel_count: u32,
    /// null or empty per the header means "unspecified (arbitrary audio)";
    /// both report as an empty string.
    pub port_type: String,
    pub in_place_pair: u32,
}

/// Ports of one plugin, captured after `plugin.init` without activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPortsReport {
    /// `clap.audio-ports` was found. Without it the spec default is a stereo
    /// 2/2 processor: both port lists stay empty and the caller explains the
    /// default.
    pub has_audio_ports_ext: bool,
    /// The official `clap.audio-ports-activation/2` id query returned
    /// non-null (`abi::CLAP_EXT_AUDIO_PORTS_ACTIVATION`, transcribed from
    /// the official `clap/ext/audio-ports-activation.h`, tag 1.2.10);
    /// plugins answering only the `draft-2` compat alias report false here.
    pub has_activation_ext: bool,
    pub inputs: Vec<PortReport>,
    pub outputs: Vec<PortReport>,
    /// Index of the first port carrying `CLAP_AUDIO_PORT_IS_MAIN`; `None`
    /// when no port carries it.
    pub main_flag_index_in: Option<u32>,
    pub main_flag_index_out: Option<u32>,
}

/// Instantiate plugin `plugin_index` from the CLAP module at `path` and
/// report its audio ports: per-direction `count`/`get` enumeration plus the
/// main-flag positions (A-3). The plugin is created, initialized, read, and
/// destroyed — never activated.
///
/// `plugin_index` is the scan-order index among the factory's non-null
/// descriptors (the probe example's per-path counter reproduces exactly
/// that order).
///
/// # Errors
///
/// Module load, factory access, plugin creation, or `init` failures surface
/// as [`PluginError`]; a Rust panic unwinding out of any plugin call becomes
/// [`PluginError::PluginPanic`] (the guard deliberately leaks the half-built
/// objects in that case, as instantiate does).
#[doc(hidden)]
pub fn probe_plugin_ports(
    path: &Path,
    plugin_index: usize,
) -> Result<PluginPortsReport, PluginError> {
    guarded(path, "probe_plugin_ports", move || {
        probe_inner(path, plugin_index)
    })
    .and_then(|report| report)
}

fn probe_inner(path: &Path, plugin_index: usize) -> Result<PluginPortsReport, PluginError> {
    let module = super::load_module(path)?;
    // SAFETY: the module handle keeps the entry mapped.
    let factory_ptr = unsafe {
        module
            .entry
            .get_factory(super::CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
    };
    if factory_ptr.is_null() {
        return Err(PluginError::Entry(
            "clap.plugin-factory not provided by module".into(),
        ));
    }
    // SAFETY: the factory belongs to the live module and is used while it
    // stays mapped (ClapModule is held through this function).
    let factory = unsafe { &*(factory_ptr as *const super::ClapPluginFactory) };
    let count = factory.plugin_count();
    if plugin_index >= count as usize {
        return Err(PluginError::Entry(format!(
            "plugin index {plugin_index} outside factory ({count} plugins)"
        )));
    }
    // The scan (and the probe example's per-path counter) enumerates
    // non-null factory descriptors only; resolve the index the same way so
    // null gaps mid-list cannot desync the example's count from the
    // descriptor this probe instantiates. S4 replaces this probe path with
    // real port discovery.
    let mut info_ptr = None;
    let mut remaining = plugin_index;
    for factory_index in 0..count {
        let candidate = factory.plugin_descriptor(factory_index);
        if candidate.is_null() {
            continue;
        }
        if remaining == 0 {
            info_ptr = Some(candidate);
            break;
        }
        remaining -= 1;
    }
    let Some(info_ptr) = info_ptr else {
        return Err(PluginError::Entry(format!(
            "plugin index {plugin_index} outside factory ({count} plugins)"
        )));
    };
    // SAFETY: factory-owned descriptor; the id is copied out immediately.
    let id = CString::new(unsafe { super::OwnedDescriptor::read(info_ptr) }.id)
        .map_err(|_| PluginError::Entry("plugin id is not a valid C string".into()))?;

    let host_state = Box::into_raw(Box::new(super::ClapHostState {
        main_thread_tag: AtomicU64::new(super::current_thread_tag()),
        audio_thread_tag: AtomicU64::new(0),
        processing_started: AtomicBool::new(false),
        callback_requested: AtomicBool::new(false),
        flush_requested: AtomicBool::new(false),
        timers: Mutex::default(),
        callbacks: Mutex::default(),
    }));
    let host = super::host_boxed(host_state);
    // SAFETY: the module keeps the factory live; host and host_state are
    // released on every path below.
    let plugin = unsafe { factory.create_plugin(&*host, id.as_ptr()) };
    if plugin.is_null() {
        // SAFETY: only the host objects were acquired so far.
        unsafe { drop(Box::from_raw(host_state)) };
        return Err(PluginError::Init("factory refused create_plugin".into()));
    }
    // SAFETY: freshly created plugin.
    if !(unsafe { ClapPlugin::init(plugin) }) {
        unsafe {
            ClapPlugin::destroy(plugin);
            drop(Box::from_raw(host_state));
        }
        return Err(PluginError::Init("plugin.init failed".into()));
    }
    // SAFETY: the plugin stays valid until destroy, which runs below.
    let plugin_ref = unsafe { &*plugin };
    // SAFETY: initialized plugin; extensions live exactly as long as it.
    let audio_ports =
        unsafe { super::extension::<ClapAudioPorts>(plugin_ref, CLAP_EXT_AUDIO_PORTS) };
    // SAFETY: as above.
    let activation = unsafe { super::extension_bytes(plugin_ref, CLAP_EXT_AUDIO_PORTS_ACTIVATION) };
    let (inputs, outputs, main_in, main_out) = match audio_ports {
        Some(ext) => {
            // SAFETY: live initialized plugin and its own ports extension.
            unsafe { enumerate_directions(plugin_ref, ext) }
        }
        None => (Vec::new(), Vec::new(), None, None),
    };

    // The plugin was never activated, so teardown follows the instantiate
    // failure-path order: destroy while the host objects are still alive,
    // then free them.
    // SAFETY: initialized plugin created in this function.
    unsafe { ClapPlugin::destroy(plugin) };
    // SAFETY: each pointer and box was acquired exactly once above.
    unsafe { drop(Box::from_raw(host_state)) };
    Ok(PluginPortsReport {
        has_audio_ports_ext: audio_ports.is_some(),
        has_activation_ext: !activation.is_null(),
        inputs,
        outputs,
        main_flag_index_in: main_in,
        main_flag_index_out: main_out,
    })
}

/// Enumerate both directions and locate the first main-flagged port index
/// in each. SAFETY: `plugin` must be initialized and `ext` must belong to
/// it. Ports whose `get` fails are skipped.
unsafe fn enumerate_directions(
    plugin: &ClapPlugin,
    ext: &ClapAudioPorts,
) -> (Vec<PortReport>, Vec<PortReport>, Option<u32>, Option<u32>) {
    // SAFETY: live initialized plugin and its own ports extension.
    let (inputs, main_in) = unsafe { enumerate_direction(plugin, ext, true) };
    // SAFETY: as above.
    let (outputs, main_out) = unsafe { enumerate_direction(plugin, ext, false) };
    (inputs, outputs, main_in, main_out)
}

/// SAFETY: `plugin` must be initialized and `ext` must belong to it.
unsafe fn enumerate_direction(
    plugin: &ClapPlugin,
    ext: &ClapAudioPorts,
    is_input: bool,
) -> (Vec<PortReport>, Option<u32>) {
    // SAFETY: live initialized plugin and its own ports extension.
    let count = unsafe { ext.count(plugin, is_input) };
    let mut ports = Vec::new();
    let mut main_index = None;
    for index in 0..count {
        // The info buffer resets before every call: a plugin that leaves
        // fields unfilled must not inherit the previous port's values.
        let mut info = ClapAudioPortInfo {
            id: 0,
            name: [0; CLAP_NAME_SIZE],
            flags: 0,
            channel_count: 0,
            port_type: std::ptr::null(),
            in_place_pair: 0,
        };
        // SAFETY: live plugin; writable info buffer.
        if !(unsafe { ext.get(plugin, index, is_input, &mut info) }) {
            continue;
        }
        if main_index.is_none() && info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0 {
            main_index = Some(index);
        }
        ports.push(PortReport {
            direction: if is_input { "in" } else { "out" },
            index,
            id: info.id,
            name: super::cstr(info.name.as_ptr()),
            flags: info.flags,
            is_main: info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0,
            channel_count: info.channel_count,
            port_type: super::cstr(info.port_type),
            in_place_pair: info.in_place_pair,
        });
    }
    (ports, main_index)
}
