//! VST2 pin properties and extra-input grouping (design 27 §4.2.5).
//!
//! [`query_pins`] is the single pin-properties enumeration, with two
//! callers: the host's open path ([`open_effect`](super::open_effect))
//! reads the input pins through it to split the inputs beyond the main
//! width into descriptor buses, and the read-only probe entry
//! [`probe_effect_pins`] reports both directions for
//! `examples/probe.rs --buses` (design 27 S0, hypothesis A-2).
//! [`split_extra_inputs`] is the single grouping implementation on top of
//! those rows: the open path fills `PluginDescriptor::buses` from it and
//! the probe prints the same groups.

use std::{ffi::c_void, os::raw::c_char, path::Path};

use crate::{
    guard::guarded,
    spec::{PluginAudioBus, PluginBusRole, PluginError},
};

use super::abi::{
    AEffect, EFF_GET_INPUT_PROPERTIES, EFF_GET_OUTPUT_PROPERTIES, VST_PIN_IS_ACTIVE,
    VST_PIN_IS_STEREO, VstPinProperties,
};

/// One pin as answered by `effGetInputProperties` / `effGetOutputProperties`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinReport {
    /// `"in"` or `"out"`.
    pub direction: &'static str,
    /// Pin index as passed to the dispatcher.
    pub index: i32,
    /// Dispatcher return value; 0 means the plugin left the struct unfilled
    /// (its flag/label fields then read as zeroed defaults here).
    pub query_result: isize,
    pub label: String,
    pub short_label: String,
    pub is_active: bool,
    pub is_stereo: bool,
    /// `VstSpeakerArrangementType`; only meaningful when the plugin sets the
    /// header's use-speaker flag, which this report does not decode.
    pub arrangement_type: i32,
}

/// Pin table of one effect, captured in the open state before activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectPinsReport {
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub flags: i32,
    pub initial_delay: i32,
    pub inputs: Vec<PinReport>,
    pub outputs: Vec<PinReport>,
}

/// Group the extra input pins (channels `first_channel..`) into descriptor
/// bus entries (design 27 §4.2.5). A pin flagged `VST_PIN_IS_STEREO` pairs
/// with its successor — readable or not, the flag promises the pair — and
/// an odd pin left over is its own mono bus. Each bus is named after its
/// group's first label and its channel offset is `first_channel` plus the
/// group's position. The role follows R-q, literally: the first label with
/// whitespace stripped and lowercased must contain `sidechain` to count as
/// a sidechain, so `SIDE-CHAIN` (which despaces to `side-chain`) stays a
/// plain aux. When nothing is readable (every `effGetInputProperties` query
/// rejected) or every readable label is empty, the whole extra input stays
/// one bus named `Aux` — VST2 offers no other bus metadata to name it by.
#[doc(hidden)]
pub fn split_extra_inputs(pins: &[PinReport], first_channel: u32) -> Vec<PluginAudioBus> {
    if pins.is_empty() {
        return Vec::new();
    }
    // A rejected query (dispatcher returned 0) left the struct zeroed:
    // empty label, no stereo flag. Normalize to the label the grouping
    // reads; `None` marks the pin as unreadable.
    let labels: Vec<Option<&str>> = pins
        .iter()
        .map(|pin| (pin.query_result != 0).then_some(pin.label.as_str()))
        .collect();
    if !labels
        .iter()
        .any(|label| label.is_some_and(|label| !label.is_empty()))
    {
        return vec![PluginAudioBus {
            index: first_channel,
            name: "Aux".to_owned(),
            channels: pins.len() as u32,
            role: PluginBusRole::Aux,
            default_active: false,
        }];
    }
    let mut buses = Vec::new();
    let mut offset = 0;
    while offset < pins.len() {
        let (label, is_stereo) = match labels[offset] {
            Some(label) => (label, pins[offset].is_stereo),
            None => ("", false),
        };
        // The stereo flag pairs this pin with its successor; the last pin
        // has no successor and stays mono even when flagged. An unreadable
        // pin is mono and borrows the fallback name — its zeroed struct
        // carries no usable metadata.
        let channels = 1 + usize::from(is_stereo && offset + 1 < pins.len());
        buses.push(PluginAudioBus {
            index: first_channel + offset as u32,
            name: if label.is_empty() { "Aux" } else { label }.to_owned(),
            channels: channels as u32,
            role: sidechain_role(label),
            default_active: false,
        });
        offset += channels;
    }
    buses
}

/// R-q on one group's first label, literally: strip whitespace, lowercase,
/// and require the substring `sidechain`. The boundary is that literal
/// substring, not a dash-tolerant reading.
fn sidechain_role(label: &str) -> PluginBusRole {
    let normalized: String = label
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    if normalized.contains("sidechain") {
        PluginBusRole::Sidechain
    } else {
        PluginBusRole::Aux
    }
}

/// Open the VST2 effect at `path` (no activation, no rendering) and report
/// its header pin counts plus per-pin properties from the pin-properties
/// dispatcher opcodes.
///
/// # Errors
///
/// Module load or effect-open failures surface as [`PluginError`]; a Rust
/// panic unwinding out of any plugin call becomes
/// [`PluginError::PluginPanic`] (the guard deliberately leaks the half-built
/// objects in that case, as instantiate does).
#[doc(hidden)]
pub fn probe_effect_pins(path: &Path) -> Result<EffectPinsReport, PluginError> {
    guarded(path, "probe_effect_pins", || probe_inner(path)).and_then(|report| report)
}

fn probe_inner(path: &Path) -> Result<EffectPinsReport, PluginError> {
    let module = super::load_module(path)?;
    // SAFETY: open_effect's internal failures close themselves; the opened
    // effect is closed below on both success and failure paths (as
    // scan_descriptor does).
    let opened = unsafe { super::open_effect(module, 48000.0, 512)? };
    // SAFETY: header fields of the live opened effect.
    let (num_inputs, num_outputs, flags, initial_delay) = unsafe {
        (
            (*opened.effect).num_inputs,
            (*opened.effect).num_outputs,
            (*opened.effect).flags,
            (*opened.effect).initial_delay,
        )
    };
    // SAFETY: the effect is open; the pin-properties opcodes are defined
    // before any activation.
    let inputs = unsafe { query_pins(opened.effect, num_inputs, EFF_GET_INPUT_PROPERTIES, "in") };
    // SAFETY: as above.
    let outputs =
        unsafe { query_pins(opened.effect, num_outputs, EFF_GET_OUTPUT_PROPERTIES, "out") };
    // SAFETY: symmetric close of a fully-opened, context-attached effect.
    unsafe { super::close_effect(opened.effect, opened.context) };
    Ok(EffectPinsReport {
        num_inputs,
        num_outputs,
        flags,
        initial_delay,
        inputs,
        outputs,
    })
}

/// Query pin properties for `0..count` through one dispatcher opcode.
/// A rejected query (return 0) still produces a report row so the index
/// sequence stays complete; its fields carry the zeroed defaults.
/// SAFETY: `effect` must be a live opened effect.
pub(crate) unsafe fn query_pins(
    effect: *mut AEffect,
    count: i32,
    opcode: i32,
    direction: &'static str,
) -> Vec<PinReport> {
    let dispatcher = |index: i32, ptr: *mut c_void| -> isize {
        // SAFETY: the open effect receives a documented control opcode with
        // a writable properties buffer.
        unsafe { ((*effect).dispatcher)(effect, opcode, index, 0, ptr, 0.0) }
    };
    let mut pins = Vec::new();
    for index in 0..count.max(0) {
        // SAFETY: zeroed plain-data struct handed to the plugin as scratch.
        let mut properties: VstPinProperties = unsafe { std::mem::zeroed() };
        let result = dispatcher(index, std::ptr::from_mut(&mut properties).cast());
        pins.push(PinReport {
            direction,
            index,
            query_result: result,
            label: fixed_cbuf_string(&properties.label),
            short_label: fixed_cbuf_string(&properties.short_label),
            is_active: properties.flags & VST_PIN_IS_ACTIVE != 0,
            is_stereo: properties.flags & VST_PIN_IS_STEREO != 0,
            arrangement_type: properties.arrangement_type,
        });
    }
    pins
}

/// Null-terminated fixed-size `[c_char; N]` buffer to String via the
/// parent's `string_from_cbuf`; `c_char as u8` is lossless for either
/// `c_char` sign.
fn fixed_cbuf_string(buffer: &[c_char]) -> String {
    let bytes: Vec<u8> = buffer.iter().map(|&c| c as u8).collect();
    super::string_from_cbuf(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal pin row; only the fields the grouping reads vary, the rest
    /// mirror the ducker fixture's answers.
    fn pin(index: usize, label: &str, query_result: isize, is_stereo: bool) -> PinReport {
        PinReport {
            direction: "in",
            index: index as i32,
            query_result,
            label: label.to_owned(),
            short_label: String::new(),
            is_active: true,
            is_stereo,
            arrangement_type: 0,
        }
    }

    #[test]
    fn stereo_flags_pair_pins_and_name_buses_from_the_first_label() {
        // The ducker fixture's extra range: a stereo-flagged pin whose
        // successor completes the pair.
        let buses = split_extra_inputs(
            &[
                pin(0, "Stereo Side Chain", 1, true),
                pin(1, "Stereo Side Chain", 1, false),
            ],
            2,
        );
        assert_eq!(
            buses,
            vec![PluginAudioBus {
                index: 2,
                name: "Stereo Side Chain".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: false,
            }]
        );
    }

    #[test]
    fn each_bus_index_is_its_first_channel_offset() {
        // Two pairs plus a lone trailing pin: three buses at offsets 0/2/4
        // past `first_channel`.
        let buses = split_extra_inputs(
            &[
                pin(0, "A", 1, true),
                pin(1, "A", 1, false),
                pin(2, "B", 1, true),
                pin(3, "B", 1, false),
                pin(4, "C", 1, false),
            ],
            2,
        );
        let shapes: Vec<_> = buses
            .iter()
            .map(|bus| (bus.index, bus.channels, bus.name.as_str()))
            .collect();
        assert_eq!(shapes, [(2, 2, "A"), (4, 2, "B"), (6, 1, "C")]);
    }

    #[test]
    fn a_flagged_last_pin_without_a_successor_stays_mono() {
        let buses = split_extra_inputs(&[pin(0, "Lone", 1, true)], 4);
        assert_eq!(buses.len(), 1);
        assert_eq!(buses[0].index, 4);
        assert_eq!(buses[0].channels, 1);
    }

    #[test]
    fn unreadable_pins_collapse_into_one_aux_bus() {
        // Every query rejected (dispatcher returned 0): the zeroed rows
        // carry no metadata, so the whole extra input stays one Aux bus.
        let buses = split_extra_inputs(&[pin(0, "", 0, false), pin(1, "", 0, false)], 2);
        assert_eq!(
            buses,
            vec![PluginAudioBus {
                index: 2,
                name: "Aux".into(),
                channels: 2,
                role: PluginBusRole::Aux,
                default_active: false,
            }]
        );
    }

    #[test]
    fn readable_but_unlabeled_pins_collapse_into_one_aux_bus() {
        let buses = split_extra_inputs(&[pin(0, "", 1, true), pin(1, "", 1, false)], 4);
        assert_eq!(buses.len(), 1);
        assert_eq!(buses[0].index, 4);
        assert_eq!(buses[0].name, "Aux");
        assert_eq!(buses[0].channels, 2);
        assert_eq!(buses[0].role, PluginBusRole::Aux);
    }

    #[test]
    fn a_stereo_flag_pairs_with_an_unreadable_successor() {
        // The flag promises the pair, so the unreadable successor is
        // absorbed instead of left as a stray mono bus.
        let buses = split_extra_inputs(
            &[pin(0, "Stereo Side Chain", 1, true), pin(1, "", 0, false)],
            2,
        );
        assert_eq!(buses.len(), 1);
        assert_eq!(buses[0].index, 2);
        assert_eq!(buses[0].channels, 2);
        assert_eq!(buses[0].role, PluginBusRole::Sidechain);
    }

    #[test]
    fn an_unreadable_pin_beyond_a_readable_mono_bus_is_a_fallback_mono_bus() {
        let buses = split_extra_inputs(&[pin(0, "Input 3", 1, false), pin(1, "", 0, false)], 2);
        let shapes: Vec<_> = buses
            .iter()
            .map(|bus| (bus.index, bus.channels, bus.name.as_str()))
            .collect();
        assert_eq!(shapes, [(2, 1, "Input 3"), (3, 1, "Aux")]);
    }

    #[test]
    fn the_sidechain_rule_is_the_literal_despaced_lowercase_substring() {
        let role = |label: &str| split_extra_inputs(&[pin(0, label, 1, false)], 0)[0].role;
        assert_eq!(role("Stereo Side Chain"), PluginBusRole::Sidechain);
        assert_eq!(role("sidechain"), PluginBusRole::Sidechain);
        assert_eq!(
            role("  Side\tChain "),
            PluginBusRole::Sidechain,
            "whitespace is stripped before the match"
        );
        assert_eq!(role("Input 3"), PluginBusRole::Aux);
        assert_eq!(
            role("SIDE-CHAIN"),
            PluginBusRole::Aux,
            "despaced to side-chain, which does not contain sidechain"
        );
        assert_eq!(role(""), PluginBusRole::Aux);
    }

    #[test]
    fn an_empty_extra_range_yields_no_buses() {
        assert!(split_extra_inputs(&[], 2).is_empty());
    }
}
