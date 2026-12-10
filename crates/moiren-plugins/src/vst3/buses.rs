//! Read-only VST3 bus diagnostics for the design 27 S0 probe
//! (`examples/probe.rs --buses`).
//!
//! Probe entry, not a host path: nothing in the scan, instantiation, or
//! processing code touches this module. It runs the lifecycle prefix of
//! [`instantiate_split_typed`](super::instantiate_split_typed) on one class
//! (factory → component → `IAudioProcessor` → host context → initialize),
//! enumerates the audio buses, fires the one-shot `setBusArrangements`
//! experiment of design 27 hypothesis A-1, and tears everything down again.
//! S4 will replace this with real bus discovery.

use std::{ffi::c_void, path::Path, sync::atomic::AtomicU32};

use crate::{guard::guarded, spec::PluginError};

use super::abi::{
    BUS_DIRECTION_INPUT, BUS_DIRECTION_OUTPUT, BUS_FLAG_DEFAULT_ACTIVE, BUS_TYPE_AUX,
    BUS_TYPE_MAIN, BusInfo, I_AUDIO_PROCESSOR_IID, I_COMPONENT_IID, IAudioProcessor, IComponent,
    IHostApplication, IPluginFactory, K_RESULT_OK, MEDIA_TYPE_AUDIO,
};

/// [`ComponentBusReport::negotiation_result`] when the one-shot
/// `setBusArrangements` experiment did not run: there was no empty aux
/// input bus, or no main input bus to copy an arrangement from.
pub const NEGOTIATION_NOT_ATTEMPTED: i32 = i32::MIN;

/// One audio bus as reported by the initialized component/processor pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusReport {
    /// `"in"` or `"out"` (the probe's rendering of `BusDirection`).
    pub direction: &'static str,
    /// Bus index within its direction, as passed to `getBusInfo`.
    pub index: i32,
    /// `"main"`, `"aux"`, or `"other"` for unknown `BusType` values.
    pub bus_type: &'static str,
    pub name: String,
    /// Channel count from `IComponent::getBusInfo` — the authoritative
    /// channel truth.
    pub channel_count: i32,
    /// `BusInfo::kDefaultActive` is set (the host is asked to activate the
    /// bus per default).
    pub default_active: bool,
    /// Speaker arrangement from `IAudioProcessor::getBusArrangement`. A
    /// rejected `getBusArrangement` is indistinguishable from an empty
    /// arrangement here (both are 0) — a u64 has no "unknown" slot; the
    /// `channel_count` field stays truthful either way.
    pub arrangement: u64,
}

/// Audio buses of one component, captured around the A-1 negotiation
/// experiment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentBusReport {
    /// Buses right after `IComponent::initialize`, as the plugin ships.
    pub before: Vec<BusReport>,
    /// `setBusArrangements` tresult, or [`NEGOTIATION_NOT_ATTEMPTED`]. The
    /// experiment fires at most once per component.
    pub negotiation_result: i32,
    /// Buses re-enumerated after the negotiation call; equal to `before`
    /// when it did not run.
    pub after: Vec<BusReport>,
}

/// Instantiate `class_id` from the VST3 module at `path` and report its
/// audio buses before and after the A-1 negotiation experiment: when an aux
/// input bus reports an empty arrangement, `setBusArrangements` is called
/// once offering every input bus an arrangement (main buses keep theirs,
/// empty aux inputs get the main input's arrangement; outputs keep theirs).
///
/// # Errors
///
/// Module load, class creation, interface query, or `initialize` failures
/// surface as [`PluginError`]; a Rust panic unwinding out of any plugin
/// call becomes [`PluginError::PluginPanic`].
#[doc(hidden)]
pub fn probe_component_buses(
    path: &Path,
    class_id: &str,
) -> Result<ComponentBusReport, PluginError> {
    guarded(path, "probe_component_buses", move || {
        probe_inner(path, class_id)
    })
    .and_then(|report| report)
}

fn probe_inner(path: &Path, class_id: &str) -> Result<ComponentBusReport, PluginError> {
    let (_module, factory) = super::load_factory(path)?;
    let Some(cid) = super::hex_to_cid(class_id) else {
        return Err(PluginError::Entry(format!(
            "descriptor id {class_id:?} is not a 32-digit class CID"
        )));
    };

    let mut component_obj: *mut c_void = std::ptr::null_mut();
    // SAFETY: live factory; the CID comes from this factory's class table.
    let create_result = unsafe {
        IPluginFactory::create_instance(factory, &cid, &I_COMPONENT_IID, &mut component_obj)
    };
    if create_result != K_RESULT_OK || component_obj.is_null() {
        return Err(PluginError::Init(format!(
            "factory refused to create the component (tresult 0x{create_result:08X}, object null: {})",
            component_obj.is_null()
        )));
    }
    let component = component_obj as *mut IComponent;
    // SAFETY: live component; the IID matches the requested interface.
    let audio = unsafe {
        IComponent::query_interface_as::<IAudioProcessor>(component, &I_AUDIO_PROCESSOR_IID)
    };
    if audio.is_null() {
        // SAFETY: only the component reference was acquired so far.
        unsafe { IComponent::release(component) };
        return Err(PluginError::Init("component has no IAudioProcessor".into()));
    }

    let host = Box::into_raw(Box::new(super::HostAppObject {
        iface: IHostApplication {
            vtable: &super::HOST_APP_VTABLE,
        },
        refs: AtomicU32::new(1),
    }));

    // SAFETY: live component; the host context object is our application.
    let result = unsafe { IComponent::initialize(component, host.cast()) };
    if result != K_RESULT_OK {
        // SAFETY: initialize failed; release exactly what was acquired.
        unsafe { release_acquired(host, audio, component) };
        return Err(PluginError::Init(format!(
            "IComponent::initialize returned 0x{result:08X}"
        )));
    }

    // SAFETY: live initialized component/processor pair.
    let (before, negotiation_result, after) =
        unsafe { enumerate_negotiate_reenumerate(component, audio) };

    // The SDK lifecycle terminates the component before its references are
    // released. SAFETY: the component was initialized in this function.
    unsafe { IComponent::terminate(component) };
    // SAFETY: every pointer and box was acquired exactly once above.
    unsafe { release_acquired(host, audio, component) };
    Ok(ComponentBusReport {
        before,
        negotiation_result,
        after,
    })
}

/// Release the plugin references and the host box acquired by
/// [`probe_inner`]. SAFETY: each pointer must be live exactly once (the
/// component already terminated is fine; its reference still needs this).
unsafe fn release_acquired(
    host: *mut super::HostAppObject,
    audio: *mut IAudioProcessor,
    component: *mut IComponent,
) {
    // SAFETY: null controller/changes slots; the given pointers are live.
    unsafe {
        super::release_plugin_objects(std::ptr::null_mut(), audio, component);
        super::free_host_objects(
            host,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
}

/// SAFETY: `component`/`audio` must be live and initialized.
unsafe fn enumerate_negotiate_reenumerate(
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
) -> (Vec<BusReport>, i32, Vec<BusReport>) {
    // SAFETY: live initialized component/processor pair.
    let before = unsafe { enumerate_all_buses(component, audio) };
    let negotiation_result = match aux_negotiation_proposal(&before) {
        Some((mut inputs, mut outputs)) => {
            // SAFETY: live processor; one arrangement per audio bus in each
            // array, exactly once (never a second call).
            unsafe { IAudioProcessor::set_bus_arrangements(audio, &mut inputs, &mut outputs) }
        }
        None => NEGOTIATION_NOT_ATTEMPTED,
    };
    let after = if negotiation_result == NEGOTIATION_NOT_ATTEMPTED {
        before.clone()
    } else {
        // SAFETY: live initialized component/processor pair.
        unsafe { enumerate_all_buses(component, audio) }
    };
    (before, negotiation_result, after)
}

/// SAFETY: `component`/`audio` must be live and initialized.
unsafe fn enumerate_all_buses(
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
) -> Vec<BusReport> {
    // SAFETY: live initialized component/processor pair.
    let mut buses = unsafe { enumerate_direction(component, audio, BUS_DIRECTION_INPUT) };
    // SAFETY: as above.
    buses.extend(unsafe { enumerate_direction(component, audio, BUS_DIRECTION_OUTPUT) });
    buses
}

/// SAFETY: `component`/`audio` must be live and initialized; `direction`
/// must be a valid `BusDirection`. Buses whose `getBusInfo` fails are
/// skipped (their index keeps its position in the report).
unsafe fn enumerate_direction(
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
    direction: i32,
) -> Vec<BusReport> {
    // SAFETY: live component.
    let count = unsafe { IComponent::get_bus_count(component, MEDIA_TYPE_AUDIO, direction) };
    let mut buses = Vec::new();
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    for index in 0..count {
        // SAFETY: live component; writable info buffer.
        if unsafe {
            IComponent::get_bus_info(component, MEDIA_TYPE_AUDIO, direction, index, &mut info)
        } != K_RESULT_OK
        {
            continue;
        }
        let mut arrangement: u64 = 0;
        // SAFETY: live processor; writable arrangement.
        let arrangement_result = unsafe {
            IAudioProcessor::get_bus_arrangement(audio, direction, index, &mut arrangement)
        };
        buses.push(BusReport {
            direction: if direction == BUS_DIRECTION_INPUT {
                "in"
            } else {
                "out"
            },
            index,
            bus_type: match info.bus_type {
                BUS_TYPE_MAIN => "main",
                BUS_TYPE_AUX => "aux",
                _ => "other",
            },
            name: super::utf16_to_string(&info.name),
            channel_count: info.channel_count,
            default_active: info.flags & BUS_FLAG_DEFAULT_ACTIVE != 0,
            // A rejected getBusArrangement reports as an empty arrangement
            // (0); `channel_count` above stays the authoritative truth.
            arrangement: if arrangement_result == K_RESULT_OK {
                arrangement
            } else {
                0
            },
        });
    }
    buses
}

/// The A-1 proposal: one arrangement per audio bus, every bus keeping its
/// reported arrangement except empty aux input buses, which are offered the
/// main input bus's arrangement. `None` when there is nothing to negotiate:
/// no empty aux input bus, or no main input bus to copy from.
fn aux_negotiation_proposal(buses: &[BusReport]) -> Option<(Vec<u64>, Vec<u64>)> {
    let main_input = buses
        .iter()
        .find(|bus| bus.direction == "in" && bus.bus_type == "main")?;
    let has_empty_aux_input = buses
        .iter()
        .any(|bus| bus.direction == "in" && bus.bus_type == "aux" && bus.arrangement == 0);
    if !has_empty_aux_input {
        return None;
    }
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for bus in buses {
        let empty_aux_input =
            bus.direction == "in" && bus.bus_type == "aux" && bus.arrangement == 0;
        let arrangement = if empty_aux_input {
            main_input.arrangement
        } else {
            bus.arrangement
        };
        if bus.direction == "in" {
            inputs.push(arrangement);
        } else {
            outputs.push(arrangement);
        }
    }
    Some((inputs, outputs))
}
