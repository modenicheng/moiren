//! VST3 audio-bus discovery beyond the main pair (design 27 §4.2.3).
//!
//! [`discover_buses`] is the single bus-enumeration implementation, with
//! two callers: the instantiate path (`super::instantiate_split_typed`)
//! fills `PluginDescriptor::buses` from it right after a successful
//! `initialize`, and the read-only probe (`examples/probe.rs --buses`,
//! design 27 S0) reaches it through [`probe_component_buses`], which runs
//! the probe's own lifecycle prefix (factory → component →
//! `IAudioProcessor` → host context → `initialize`) on one class.
//!
//! Discovery enumerates both directions, offers the main input's
//! arrangement once via `setBusArrangements` to aux input buses that ship
//! an empty one, re-enumerates, and classifies every bus beyond the first
//! main of its direction: input buses become `Sidechain` entries and
//! output buses `Aux` entries — metadata only, activation and routing are
//! separate tasks.

use std::{ffi::c_void, path::Path, sync::atomic::AtomicU32};

use crate::{
    guard::guarded,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginError},
};

use super::abi::{
    BUS_DIRECTION_INPUT, BUS_DIRECTION_OUTPUT, BUS_FLAG_DEFAULT_ACTIVE, BUS_TYPE_AUX,
    BUS_TYPE_MAIN, BusInfo, I_AUDIO_PROCESSOR_IID, I_COMPONENT_IID, IAudioProcessor, IComponent,
    IHostApplication, IPluginFactory, K_RESULT_OK, MEDIA_TYPE_AUDIO,
};

/// [`ComponentBusReport::negotiation_result`] when the one-shot
/// `setBusArrangements` experiment did not run: there was no empty aux
/// input bus, no main input bus to copy an arrangement from, or a failed
/// bus read made the table unfit to negotiate from.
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

/// Everything [`discover_buses`] learned about one component: the
/// [`ComponentBusReport`] tables plus the descriptor layout derived from
/// the final table.
pub(crate) struct BusDiscovery {
    /// Buses right after `IComponent::initialize`, as the plugin ships.
    pub(crate) before: Vec<BusReport>,
    /// `setBusArrangements` tresult, or [`NEGOTIATION_NOT_ATTEMPTED`].
    pub(crate) negotiation_result: i32,
    /// Buses as last observed: re-enumerated after the negotiation call,
    /// equal to `before` when it did not run. The layout is derived from
    /// this table.
    pub(crate) after: Vec<BusReport>,
    /// The `PluginDescriptor::buses` content: every bus beyond the first
    /// main of its direction, with non-main input buses that still report
    /// no arrangement dropped.
    pub(crate) layout: PluginBusLayout,
}

/// Audio buses beyond the main pair of an initialized VST3 component
/// (design 27 §4.2.3). Call it after `initialize` and before
/// `setupProcessing`; an aux input with an empty arrangement is negotiated
/// once toward the main arrangement, and any non-main input bus still
/// reporting no arrangement afterwards stays out of the layout. Every
/// read failure degrades instead of erroring: unread buses stay out of the
/// report, and a failed read disables the negotiation fallback.
///
/// # Errors
///
/// Only a Rust panic unwinding out of a plugin call (converted by
/// [`guarded`] into [`PluginError::PluginPanic`]); bus reads themselves
/// never fail the discovery.
///
/// # Safety
///
/// `component`/`audio` must be a live, initialized component/processor
/// pair — both callers call this right after their own successful
/// `initialize`.
pub(crate) unsafe fn discover_buses(
    path: &Path,
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
) -> Result<BusDiscovery, PluginError> {
    // SAFETY: the caller contract above.
    unsafe { guarded(path, "discover_buses", || discover_inner(component, audio)) }
}

/// SAFETY: `component`/`audio` must be live and initialized.
unsafe fn discover_inner(component: *mut IComponent, audio: *mut IAudioProcessor) -> BusDiscovery {
    // SAFETY: live initialized component/processor pair.
    let (before, reads_complete) = unsafe { enumerate_all_buses(component, audio) };
    // The negotiation is a fallback, never a premise: offer the main
    // input's arrangement to aux inputs that shipped empty, exactly once.
    let negotiation_result = match negotiation_proposal_if_complete(&before, reads_complete) {
        Some((mut inputs, mut outputs)) => {
            // SAFETY: live processor; one arrangement per audio bus in
            // each array, exactly once (never a second call).
            unsafe { IAudioProcessor::set_bus_arrangements(audio, &mut inputs, &mut outputs) }
        }
        None => NEGOTIATION_NOT_ATTEMPTED,
    };
    let after = if negotiation_result == NEGOTIATION_NOT_ATTEMPTED {
        before.clone()
    } else {
        // SAFETY: live initialized component/processor pair.
        unsafe { enumerate_all_buses(component, audio).0 }
    };
    let layout = bus_layout(&after);
    BusDiscovery {
        before,
        negotiation_result,
        after,
        layout,
    }
}

/// Instantiate `class_id` from the VST3 module at `path` and report its
/// audio buses before and after the A-1 negotiation experiment: when an aux
/// input bus reports an empty arrangement, `setBusArrangements` is called
/// once offering every input bus an arrangement (main buses keep theirs,
/// empty aux inputs get the main input's arrangement; outputs keep theirs).
/// The tables come from [`discover_buses`], the production discovery the
/// instantiate path uses.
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
        probe_inner(path, class_id).map(
            |BusDiscovery {
                 before,
                 negotiation_result,
                 after,
                 ..
             }| ComponentBusReport {
                before,
                negotiation_result,
                after,
            },
        )
    })
    .and_then(|report| report)
}

fn probe_inner(path: &Path, class_id: &str) -> Result<BusDiscovery, PluginError> {
    let factory_handle = super::load_factory(path)?;
    let factory = factory_handle.as_ptr();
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

    // Discovery is guarded internally, so this cannot unwind past the
    // teardown below.
    // SAFETY: live initialized component/processor pair.
    let discovery = unsafe { discover_buses(path, component, audio) };

    // The SDK lifecycle terminates the component before its references are
    // released. SAFETY: the component was initialized in this function.
    unsafe { IComponent::terminate(component) };
    // SAFETY: every pointer and box was acquired exactly once above.
    unsafe { release_acquired(host, audio, component) };
    discovery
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

/// SAFETY: `component`/`audio` must be live and initialized. The flag is
/// `false` when any per-bus read failed: the table is then incomplete and
/// must not drive a `setBusArrangements` proposal.
unsafe fn enumerate_all_buses(
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
) -> (Vec<BusReport>, bool) {
    // SAFETY: live initialized component/processor pair.
    let (mut buses, mut complete) =
        unsafe { enumerate_direction(component, audio, BUS_DIRECTION_INPUT) };
    // SAFETY: as above.
    let (outputs, outputs_complete) =
        unsafe { enumerate_direction(component, audio, BUS_DIRECTION_OUTPUT) };
    buses.extend(outputs);
    complete &= outputs_complete;
    (buses, complete)
}

/// SAFETY: `component`/`audio` must be live and initialized; `direction`
/// must be a valid `BusDirection`. Buses whose `getBusInfo` fails are
/// skipped (their index keeps its position in the report); a failed
/// `getBusArrangement` reports as an empty arrangement (a u64 has no
/// "unknown" slot). Either failure clears the returned completeness flag so
/// the negotiation fallback is skipped.
unsafe fn enumerate_direction(
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
    direction: i32,
) -> (Vec<BusReport>, bool) {
    // SAFETY: live component.
    let count = unsafe { IComponent::get_bus_count(component, MEDIA_TYPE_AUDIO, direction) };
    let mut buses = Vec::new();
    let mut complete = true;
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    for index in 0..count {
        // SAFETY: live component; writable info buffer.
        if unsafe {
            IComponent::get_bus_info(component, MEDIA_TYPE_AUDIO, direction, index, &mut info)
        } != K_RESULT_OK
        {
            complete = false;
            continue;
        }
        let mut arrangement: u64 = 0;
        // SAFETY: live processor; writable arrangement.
        let arrangement_result = unsafe {
            IAudioProcessor::get_bus_arrangement(audio, direction, index, &mut arrangement)
        };
        if arrangement_result != K_RESULT_OK {
            // A rejected read must not seed the negotiation proposal with a
            // guessed 0 for this bus.
            complete = false;
        }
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
    (buses, complete)
}

/// The descriptor layout for the buses beyond the main pair: the first
/// main bus of each direction *is* the main pair (its width already lives
/// in `input_channels` / `output_channels`), every later input bus is
/// recorded as a sidechain and every later output bus as an aux tap, with
/// the VST3-native bus index, `getBusInfo` name, channel count and
/// default-active flag. Non-main input buses that still report an empty
/// arrangement after the negotiation fallback stay hidden — there is no
/// routable arrangement to describe — and buses whose `getBusInfo` failed
/// never entered the table, so neither kind is exposed.
fn bus_layout(buses: &[BusReport]) -> PluginBusLayout {
    let mut layout = PluginBusLayout::default();
    let mut main_input_seen = false;
    let mut main_output_seen = false;
    for bus in buses {
        let is_input = bus.direction == "in";
        let main_seen = if is_input {
            &mut main_input_seen
        } else {
            &mut main_output_seen
        };
        if !*main_seen && bus.bus_type == "main" {
            *main_seen = true;
            continue;
        }
        // The hide rule covers every non-main input bus, not only aux-typed
        // ones: `bus_type` is a raw i32 from plugin memory, so a misreporting
        // plugin can ship a second main or an unknown type, and a bus with no
        // arrangement has nothing routable to describe either way. Outputs
        // are never hidden — their entries carry the reported channel count
        // as-is.
        if is_input && bus.arrangement == 0 {
            continue;
        }
        let entry = PluginAudioBus {
            index: bus.index as u32,
            name: bus.name.clone(),
            channels: bus.channel_count.max(0) as u32,
            role: if is_input {
                PluginBusRole::Sidechain
            } else {
                PluginBusRole::Aux
            },
            default_active: bus.default_active,
        };
        if is_input {
            layout.aux_inputs.push(entry);
        } else {
            layout.aux_outputs.push(entry);
        }
    }
    layout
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

/// [`aux_negotiation_proposal`] gated on read completeness: an incomplete
/// table must not drive `setBusArrangements`, because a failed arrangement
/// read reports as 0 and offering that guessed 0 to the plugin could blank
/// a working bus. `None` therefore means "do not call the plugin", whether
/// there is nothing to negotiate or a read failed.
fn negotiation_proposal_if_complete(
    buses: &[BusReport],
    reads_complete: bool,
) -> Option<(Vec<u64>, Vec<u64>)> {
    if !reads_complete {
        return None;
    }
    aux_negotiation_proposal(buses)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus table row with only the fields the proposal logic reads.
    fn bus(
        direction: &'static str,
        index: i32,
        bus_type: &'static str,
        arrangement: u64,
    ) -> BusReport {
        BusReport {
            direction,
            index,
            bus_type,
            name: format!("{bus_type} {index}"),
            channel_count: arrangement.count_ones() as i32,
            default_active: true,
            arrangement,
        }
    }

    #[test]
    fn proposal_is_skipped_when_every_aux_arrangement_is_set() {
        // The ducker fixture's shape: every declared bus reports a stereo
        // arrangement, so there is nothing to negotiate.
        let table = vec![
            bus("in", 0, "main", 3),
            bus("in", 1, "aux", 3),
            bus("out", 0, "main", 3),
            bus("out", 1, "aux", 3),
        ];
        assert_eq!(aux_negotiation_proposal(&table), None);
    }

    #[test]
    fn proposal_offers_the_main_arrangement_only_to_empty_aux_inputs() {
        let table = vec![
            bus("in", 0, "main", 3), // main input: keeps its own arrangement
            bus("in", 1, "aux", 0),  // empty aux input: offered the main's 3
            bus("in", 2, "aux", 7),  // set aux input: keeps its own
            bus("out", 0, "main", 3),
            bus("out", 1, "aux", 0), // empty aux output: not negotiated
        ];
        let (inputs, outputs) = aux_negotiation_proposal(&table).expect("a proposal exists");
        assert_eq!(inputs, vec![3, 3, 7], "only the empty aux input slot moves");
        assert_eq!(outputs, vec![3, 0], "outputs pass through untouched");
    }

    #[test]
    fn proposal_needs_a_main_input_to_copy_an_arrangement_from() {
        let table = vec![bus("in", 0, "aux", 0), bus("out", 0, "main", 3)];
        assert_eq!(aux_negotiation_proposal(&table), None);
    }

    #[test]
    fn negotiation_is_abandoned_when_any_bus_read_failed() {
        // The discover_inner gate: a table that missed reads must not drive
        // setBusArrangements, even when it still has an empty aux input —
        // the failed arrangement read reports as 0 and the offer would
        // blank a working bus.
        let table = vec![
            bus("in", 0, "main", 3),
            bus("in", 1, "aux", 0),
            bus("out", 0, "main", 3),
        ];
        assert_eq!(
            negotiation_proposal_if_complete(&table, false),
            None,
            "an incomplete table never drives the negotiation"
        );
        assert!(negotiation_proposal_if_complete(&table, true).is_some());
    }

    #[test]
    fn layout_classifies_buses_beyond_the_main_pair_and_keeps_native_indices() {
        // A bus whose getBusInfo failed never enters the table, so the
        // input at native index 1 is missing here; survivors keep their
        // native indices instead of being renumbered.
        let table = vec![
            bus("in", 0, "main", 3),
            // native input index 1: unreadable, absent from the table
            bus("in", 2, "aux", 3),
            bus("in", 3, "other", 7),
            bus("out", 0, "main", 3),
            bus("out", 1, "aux", 3),
        ];
        let layout = bus_layout(&table);
        assert_eq!(
            layout
                .aux_inputs
                .iter()
                .map(|bus| (bus.index, bus.role))
                .collect::<Vec<_>>(),
            vec![(2, PluginBusRole::Sidechain), (3, PluginBusRole::Sidechain)],
            "every non-main input is a sidechain entry at its native index"
        );
        assert_eq!(
            layout
                .aux_outputs
                .iter()
                .map(|bus| (bus.index, bus.role))
                .collect::<Vec<_>>(),
            vec![(1, PluginBusRole::Aux)],
            "every non-main output is an aux entry at its native index"
        );
    }

    #[test]
    fn layout_hides_every_non_main_input_bus_that_still_reports_no_arrangement() {
        let table = vec![
            bus("in", 0, "main", 3),
            bus("in", 1, "aux", 0),   // still-empty aux input: hidden
            bus("in", 2, "main", 0),  // misreported second main, empty: hidden
            bus("in", 3, "other", 0), // unknown type, empty: hidden
            bus("in", 4, "other", 3), // unknown type with an arrangement: kept
            bus("out", 0, "main", 3),
            bus("out", 1, "aux", 0), // an empty aux OUTPUT is recorded as-is
        ];
        let layout = bus_layout(&table);
        assert_eq!(
            layout
                .aux_inputs
                .iter()
                .map(|bus| bus.index)
                .collect::<Vec<_>>(),
            vec![4],
            "only the non-main input with a routable arrangement survives"
        );
        assert_eq!(
            layout
                .aux_outputs
                .iter()
                .map(|bus| (bus.index, bus.channels))
                .collect::<Vec<_>>(),
            vec![(1, 0)],
            "outputs are never hidden for an empty arrangement"
        );
    }
}
