//! Read-only VST2 pin diagnostics for the design 27 S0 probe
//! (`examples/probe.rs --buses`).
//!
//! Probe entry, not a host path: nothing in the scan, instantiation, or
//! processing code touches this module. It opens one effect through the
//! same [`open_effect`](super::open_effect) prefix as
//! [`scan_descriptor`](super::scan_descriptor), queries
//! `effGetInputProperties` / `effGetOutputProperties` per pin (design 27
//! hypothesis A-2), and closes the effect again — never activated, never
//! rendered. S4 will replace this with real input-bus discovery (§4.2.5).

use std::{ffi::c_void, os::raw::c_char, path::Path};

use crate::{guard::guarded, spec::PluginError};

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
unsafe fn query_pins(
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
