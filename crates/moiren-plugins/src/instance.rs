//! The format-agnostic realtime instance contract.

use crate::spec::{PluginDescriptor, PluginError, PluginParamEvent, PluginProcessError};

/// One auxiliary input bus (sidechain or aux), already channel-adapted to the
/// width the plugin declares for this bus (design 27 §4.2.2).
///
/// `'a` borrows this entry for the call; `'s` is how long its slices are
/// loaned. See [`PluginProcessAudio`] for why the two are separate.
pub struct PluginAuxInput<'a, 's> {
    /// One slice per declared channel of this bus.
    pub channels: &'a [&'s [f32]],
    /// `false`: nothing is routed into this bus. The backend then feeds the
    /// plugin its own never-written zero plane and reports the bus silent
    /// instead of reading these slices as audio — the slices remain all
    /// zero by contract, but the backend no longer depends on it (design 27
    /// §4.2.3, R-be).
    pub connected: bool,
}

/// Explicit multi-bus view of one block (design 27 §4.2.2). Built on the
/// stack by the caller; nothing here allocates.
///
/// The two lifetimes are deliberately separate. `'a` is how long the view is
/// borrowed (one `process` call); `'s` is the lifetime of the channel slices
/// themselves and may well outlive `'a`. A host that keeps preallocated
/// pointer tables hands them over as-is when `'s` is allowed to stay long,
/// whereas a single lifetime would make the view invariant over `'s` and
/// force every such caller to narrow its output table by a `transmute`.
pub struct PluginProcessAudio<'a, 's> {
    /// Main input bus channel slices, exactly as before: the width equals the
    /// live descriptor's input channel count.
    pub main_inputs: &'a [&'s [f32]],
    /// Main output bus channel slices, exactly as before: the width equals the
    /// live descriptor's output channel count.
    pub main_outputs: &'a mut [&'s mut [f32]],
    /// Position `i` is `PluginBusLayout::aux_inputs[i]` of the descriptor.
    /// Slices arrive already channel-adapted and f32-converted by the host.
    /// The slice may be shorter than the layout (or empty): entries beyond
    /// its end count as unconnected, and the backend serves them from its
    /// own zero plane with the silence bits set, so passing less can never
    /// make the plugin read stale memory (design 27 §4.2.3, R-be).
    pub aux_inputs: &'a [PluginAuxInput<'a, 's>],
}

/// A live plugin instance driven by the engine's audio thread.
///
/// Lifecycle: [`crate::instantiate`] creates, initializes and activates the
/// plugin; `Drop` deactivates, destroys and unloads it. All non-`process`
/// methods are control-side only and are panic-guarded by the host
/// (a Rust panic unwinding out of the plugin becomes
/// [`PluginError::PluginPanic`]); `Drop` teardown is deliberately not
/// guarded, because there is no caller to report to and calling back into
/// a panicking plugin is unsound. `process` is the realtime contract: it
/// must not allocate, lock, log or call the OS. The plugin's own
/// allocations are its author's responsibility — this crate only
/// guarantees that the host plumbing around it allocates nothing per call.
///
/// # Why `process` has no panic guard
///
/// The plugin entry points are `extern "C"`/`extern "system"` functions,
/// and the Rust `"C"` ABI is defined to abort on unwind: a Rust plugin
/// compiled with today's toolchains never legitimately unwinds across
/// `process`, and an unwind that nevertheless crosses an `extern "C"`
/// frame without aborting is undefined behavior that `catch_unwind`
/// cannot soundly intercept (the abort shim lives at that boundary).
/// Catching would also be useless as a safety story — segfaults and SEH-
/// translated C++ exceptions never were Rust unwinds — and `catch_unwind`'s
/// panic path allocates, which the RT contract forbids. A `panic=abort`
/// host profile changes none of this reasoning: it converts unwinds into
/// aborts, so there is still nothing to catch. Runtime crash isolation is
/// therefore only achievable by instantiating plugins out of process; see
/// the crate guide's follow-up line (2026-11-11 audit, M3).
pub trait PluginInstance: Send {
    /// Live descriptor; the channel counts reflect what the plugin actually
    /// negotiated, unlike a scanned descriptor which may be partial.
    fn descriptor(&self) -> &PluginDescriptor;
    fn parameters(&self) -> &[crate::spec::PluginParameterSpec];
    /// Read the live value on the control side, independently of the
    /// factory default in the parameter descriptor.
    fn parameter_value(&self, _id: u32) -> Result<Option<f64>, PluginError> {
        Ok(None)
    }
    /// Plugin-reported latency in frames; constant while activated.
    fn latency_frames(&self) -> u32 {
        0
    }
    /// One audio block as an explicit multi-bus view. `main_inputs` /
    /// `main_outputs` keep their previous length and meaning: the main bus
    /// channel slices, whose width equals the descriptor's channel counts.
    /// `aux_inputs` correspond positionally to the live descriptor's
    /// `buses.aux_inputs` (position `i` is auxiliary bus `i`), and every
    /// slice the host passes there is already channel-adapted and
    /// f32-converted; the list may be shorter than the layout, with missing
    /// entries served as unconnected (backend zero plane plus silence
    /// flags). `events` apply at the first frame of the block.
    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError>;
    /// Opaque plugin state chunk; control-side only. `None` when the plugin
    /// (or format) cannot store state.
    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        Ok(None)
    }
    fn load_state(&mut self, _state: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
    /// Factory preset names in selection order, as the plugin itself spells
    /// them. Collected by the scan probe and rendered by the preset picker;
    /// empty when the format (or this plugin) exposes no factory presets —
    /// VST3 programs and CLAP preset discovery are separate, format-specific
    /// surfaces that are not probed yet.
    fn preset_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Select a factory preset by its index into [`Self::preset_names`].
    /// Control-side; an error means the format or plugin cannot select
    /// presets (callers only pass indexes a scan actually reported). On
    /// success the reported parameter table reflects the selected state, so
    /// hosts diffing against it never swallow the first automation.
    fn select_preset(&mut self, _index: u32) -> Result<(), PluginError> {
        Err(PluginError::State(
            "plugin exposes no selectable presets".into(),
        ))
    }
}
