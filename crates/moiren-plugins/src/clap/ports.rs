//! CLAP audio-port discovery (design 27 §4.2.4) and the design 27 S0 probe
//! (`examples/probe.rs --buses`).
//!
//! [`discover_ports`] is the single port-enumeration implementation, with
//! two callers: the instantiate path (`super::instantiate_parts`) fills the
//! descriptor's main widths and bus layout from it, and the read-only probe
//! ([`probe_plugin_ports`]) runs the same lifecycle prefix (module →
//! entry.init → factory → host object → `create_plugin` → `plugin.init`)
//! and adds the activation-extension flag and the raw per-port tables on
//! top of the discovery result. The probe tears the plugin and host
//! objects down again — the plugin is never activated.

use std::{
    ffi::CString,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64},
    },
};

use crate::{
    guard::guarded,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginError},
};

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

/// The discovery result (design 27 §4.2.4): the raw port tables plus the
/// descriptor fields derived from them.
pub(crate) struct ClapPortLayout {
    /// Every input port in `clap.audio-ports` order; ports whose `get` call
    /// failed stay out of the table.
    pub(crate) inputs: Vec<PortReport>,
    /// Every output port in `clap.audio-ports` order.
    pub(crate) outputs: Vec<PortReport>,
    /// Input ports the plugin declared (`clap_audio_ports.count()` read at
    /// discovery time). The RT buffer table is sized to this because the
    /// official `process.h` contract matches the host's buffer count against
    /// it, which is why a failed `get` call leaves a hole rather than
    /// shrinking the declared shape.
    pub(crate) input_port_count: u32,
    /// Output ports the plugin declared, same contract as
    /// [`ClapPortLayout::input_port_count`].
    pub(crate) output_port_count: u32,
    /// Width of the main input port (index 0). 0 when index 0 is missing or
    /// unreadable — the caller's main-pair check rejects that (R-x).
    pub(crate) main_input_channels: u32,
    /// Width of the main output port (index 0).
    pub(crate) main_output_channels: u32,
    /// Ports beyond the main pair: input index >= 1 as sidechain inputs,
    /// output index >= 1 as aux outputs.
    pub(crate) buses: PluginBusLayout,
    /// A port carries `CLAP_AUDIO_PORT_IS_MAIN` at an index other than 0.
    /// The official header pins the main port at index 0; discovery keeps
    /// index 0 (R-y) and the caller logs this once.
    pub(crate) main_flag_misplaced: bool,
}

/// Audio ports of an initialized CLAP plugin (design 27 §4.2.4): index 0 is
/// the main port of each direction regardless of where the MAIN flag sits;
/// later input ports are sidechain inputs, later output ports are discarded
/// aux outputs. `None` when the plugin has no audio-ports extension.
///
/// # Safety contract (call sites)
///
/// `plugin` must be initialized and must not be destroyed while the
/// returned layout is used; `audio_ports` must belong to it.
pub(crate) fn discover_ports(
    plugin: &ClapPlugin,
    audio_ports: Option<&ClapAudioPorts>,
) -> Option<ClapPortLayout> {
    let ext = audio_ports?;
    // SAFETY: initialized plugin and its own ports extension.
    let (input_port_count, inputs) = unsafe { enumerate_direction(plugin, ext, true) };
    // SAFETY: as above.
    let (output_port_count, outputs) = unsafe { enumerate_direction(plugin, ext, false) };
    Some(build_layout(
        inputs,
        outputs,
        input_port_count,
        output_port_count,
    ))
}

/// Fold the enumerated port tables into the layout (R-y): index 0 is the
/// main port of each direction — its width is the main width, whatever the
/// MAIN flag reports — and every port at index >= 1 becomes a bus entry
/// (inputs as sidechains, outputs as aux taps, `default_active` false
/// because CLAP has no such concept). The declared counts ride along for
/// the instantiate path's RT table sizing. Pure so the flag-placement cases
/// are testable without a plugin object. Ports whose `get` failed never
/// entered the tables; a missing index 0 therefore reports a zero-width
/// main port, which the caller's main-pair check rejects (R-x).
fn build_layout(
    inputs: Vec<PortReport>,
    outputs: Vec<PortReport>,
    input_port_count: u32,
    output_port_count: u32,
) -> ClapPortLayout {
    let main_input_channels = inputs
        .iter()
        .find(|port| port.index == 0)
        .map_or(0, |port| port.channel_count);
    let main_output_channels = outputs
        .iter()
        .find(|port| port.index == 0)
        .map_or(0, |port| port.channel_count);
    let mut buses = PluginBusLayout::default();
    for port in inputs.iter().filter(|port| port.index > 0) {
        buses.aux_inputs.push(PluginAudioBus {
            index: port.index,
            name: port.name.clone(),
            channels: port.channel_count,
            role: PluginBusRole::Sidechain,
            default_active: false,
        });
    }
    for port in outputs.iter().filter(|port| port.index > 0) {
        buses.aux_outputs.push(PluginAudioBus {
            index: port.index,
            name: port.name.clone(),
            channels: port.channel_count,
            role: PluginBusRole::Aux,
            default_active: false,
        });
    }
    let main_flag_misplaced = inputs
        .iter()
        .chain(&outputs)
        .any(|port| port.is_main && port.index > 0);
    ClapPortLayout {
        inputs,
        outputs,
        input_port_count,
        output_port_count,
        main_input_channels,
        main_output_channels,
        buses,
        main_flag_misplaced,
    }
}

/// Instantiate plugin `plugin_index` from the CLAP module at `path` and
/// report its audio ports through [`discover_ports`] (the production
/// discovery), plus the S0 extras: the `clap.audio-ports-activation`
/// id query and the first main-flag position per direction (A-3). The
/// plugin is created, initialized, read, and destroyed — never activated.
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
    // descriptor this probe instantiates. This index resolution is probe
    // bookkeeping; the port enumeration itself is [`discover_ports`].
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
    // The probe reports through the production discovery: same enumeration,
    // same index-0-as-main ruling. The S0 extras — the activation-extension
    // flag and the first MAIN-flag position per direction — derive from the
    // discovery tables.
    let layout = discover_ports(plugin_ref, audio_ports);
    let (inputs, outputs) = layout.map_or((Vec::new(), Vec::new()), |l| (l.inputs, l.outputs));
    let main_flag_index = |ports: &[PortReport]| {
        ports
            .iter()
            .find(|port| port.is_main)
            .map(|port| port.index)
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
        main_flag_index_in: main_flag_index(&inputs),
        main_flag_index_out: main_flag_index(&outputs),
        inputs,
        outputs,
    })
}

/// Enumerate one direction of the `clap.audio-ports` table, returning the
/// declared port count next to the successfully read ports. SAFETY:
/// `plugin` must be initialized and `ext` must belong to it. Ports whose
/// `get` fails are skipped (leaving a hole below the count).
unsafe fn enumerate_direction(
    plugin: &ClapPlugin,
    ext: &ClapAudioPorts,
    is_input: bool,
) -> (u32, Vec<PortReport>) {
    // SAFETY: live initialized plugin and its own ports extension.
    let count = unsafe { ext.count(plugin, is_input) };
    let mut ports = Vec::new();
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
    (count, ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal port row; only the fields the layout derivation reads
    /// vary, the rest mirror the ducker fixture's stereo ports.
    fn port(direction: &'static str, index: u32, is_main: bool, channels: u32) -> PortReport {
        PortReport {
            direction,
            index,
            id: index + 1,
            name: format!("port {index}"),
            flags: if is_main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 },
            is_main,
            channel_count: channels,
            port_type: "stereo".into(),
            in_place_pair: 0,
        }
    }

    #[test]
    fn main_ports_are_index_zero_with_the_flag_there() {
        // The ducker fixture's shape: MAIN at index 0, one sidechain port
        // per direction at index 1.
        let layout = build_layout(
            vec![port("in", 0, true, 2), port("in", 1, false, 2)],
            vec![port("out", 0, true, 2), port("out", 1, false, 2)],
            2,
            2,
        );
        assert_eq!(layout.main_input_channels, 2);
        assert_eq!(layout.main_output_channels, 2);
        assert_eq!(layout.input_port_count, 2);
        assert_eq!(layout.output_port_count, 2);
        assert!(!layout.main_flag_misplaced);
        assert_eq!(
            layout.buses.aux_inputs,
            vec![PluginAudioBus {
                index: 1,
                name: "port 1".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: false,
            }]
        );
        assert_eq!(layout.buses.aux_outputs.len(), 1);
        assert_eq!(layout.buses.aux_outputs[0].role, PluginBusRole::Aux);
    }

    #[test]
    fn the_main_flag_position_does_not_move_the_main_port() {
        // MAIN on index 1: discovery keeps index 0 as the main port (R-y)
        // and reports the flag mismatch for the caller to log.
        let layout = build_layout(
            vec![port("in", 0, false, 2), port("in", 1, true, 4)],
            vec![port("out", 0, false, 2), port("out", 1, true, 4)],
            2,
            2,
        );
        assert_eq!(layout.main_input_channels, 2, "index 0 stays the main port");
        assert_eq!(layout.main_output_channels, 2);
        assert!(layout.main_flag_misplaced);
        // The flagged port at index 1 is still a non-main bus entry.
        assert_eq!(layout.buses.aux_inputs[0].channels, 4);
    }

    #[test]
    fn a_plugin_without_main_flags_still_uses_index_zero() {
        let layout = build_layout(
            vec![port("in", 0, false, 1), port("in", 1, false, 1)],
            vec![port("out", 0, false, 1)],
            2,
            1,
        );
        assert_eq!(layout.main_input_channels, 1);
        assert_eq!(layout.main_output_channels, 1);
        assert!(!layout.main_flag_misplaced);
        assert_eq!(layout.buses.aux_inputs.len(), 1);
        assert!(layout.buses.aux_outputs.is_empty());
    }

    #[test]
    fn more_input_ports_than_output_ports_is_fine() {
        let layout = build_layout(
            vec![
                port("in", 0, true, 2),
                port("in", 1, false, 2),
                port("in", 2, false, 2),
            ],
            vec![port("out", 0, true, 2)],
            3,
            1,
        );
        assert_eq!(layout.main_input_channels, 2);
        assert_eq!(layout.main_output_channels, 2);
        assert_eq!(layout.buses.aux_inputs.len(), 2);
        assert!(layout.buses.aux_outputs.is_empty());
    }

    #[test]
    fn a_missing_index_zero_reports_a_zero_width_main_port() {
        // Ports whose `get` fails never enter the table; with index 0
        // missing but a later port present (here even carrying the MAIN
        // flag), the direction has no main port: the width stays 0 — never
        // promoted by flag or by position — while index 1 still enters the
        // layout as an auxiliary input. The caller's main-pair check
        // rejects the plugin (R-x).
        let layout = build_layout(
            vec![port("in", 1, true, 4)],
            vec![port("out", 0, true, 2)],
            2,
            1,
        );
        assert_eq!(
            layout.main_input_channels, 0,
            "a missing index 0 is never promoted"
        );
        assert_eq!(layout.main_output_channels, 2);
        assert!(
            layout.main_flag_misplaced,
            "the MAIN flag off index 0 is reported"
        );
        assert_eq!(
            layout.buses.aux_inputs,
            vec![PluginAudioBus {
                index: 1,
                name: "port 1".into(),
                channels: 4,
                role: PluginBusRole::Sidechain,
                default_active: false,
            }]
        );
    }
}
