//! Third-party plugin hosting for Moiren: CLAP, VST2, and VST3 binary
//! loading, scanning, and realtime instances.
//!
//! This crate is deliberately a leaf: it knows the plugin ABIs and its own
//! [`spec`] types, nothing about the engine. The engine crate adapts live
//! [`PluginInstance`]s onto its `RtProcessor` contract.
//!
//! # Realtime contract
//!
//! [`PluginInstance::process`] is the only realtime entry point. All host
//! plumbing it touches (pointer tables, event queues, parameter-change
//! containers) is preallocated at instantiation; the host side of the call
//! performs no allocation, locking, or syscalls. A plugin's own RT behavior
//! is its author's responsibility.
//!
//! # Licensing notes
//!
//! CLAP ABI declarations are transcribed from the MIT-licensed clap headers.
//! VST3 interface declarations are transcribed from the Steinberg VST3 SDK
//! pluginterfaces headers (GPLv3/proprietary dual-licensed SDK); only the
//! published binary interface constants and layouts are reproduced, which
//! is the same approach as other independent hosts. The VST2 SDK is no
//! longer distributed; the AEffect interface mirrored here is the public,
//! widely documented binary interface that existing plugins were built
//! against, re-derived from the published specification.

pub mod clap;
pub mod editor;
pub mod sandbox;
pub mod scan;
#[doc(hidden)]
pub mod scanner;
pub mod spec;
pub mod vst2;
pub mod vst3;

mod guard;
mod instance;
mod module;
mod plumbing;

pub use editor::{
    EditorHostCallbacks, EditorSize, NoopEditorCallbacks, PluginController, PluginInstanceId,
    RawWindowHandle, SplitPluginPair,
};
pub use instance::{PluginAuxInput, PluginInstance, PluginProcessAudio};
pub use spec::{
    PluginDescriptor, PluginError, PluginFormat, PluginParamEvent, PluginParameterSpec,
    PluginProcessError, PluginSupportError,
};

/// Initialize the CLAP host's lazy per-thread tag on the calling thread.
///
/// Realtime threads call this once at boot, before their first audio block;
/// otherwise the first block pays the thread-local storage allocation.
pub fn prime_rt_thread_tags() {
    clap::prime_rt_thread_tags();
}

/// Create a live, activated plugin instance from a scanned descriptor.
///
/// Control-side only. `sample_rate`/`max_block_frames` must match the engine
/// configuration that will drive `process`; the instance activates for
/// exactly those bounds. The descriptor's channel counts must satisfy the
/// equal-width main-bus rule (enforced here with
/// [`PluginError::NoAudioPorts`]). A Rust panic unwinding out of any plugin
/// call during instantiation becomes [`PluginError::PluginPanic`]; the host
/// process survives and the half-built plugin object is deliberately leaked
/// (never call back into a plugin that just panicked).
pub fn instantiate(
    descriptor: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<Box<dyn PluginInstance>, PluginError> {
    // Every format's instantiate covers all control-side FFI of the setup
    // path (module load, entry init, factory queries, create/init/activate)
    // inside one guard frame.
    let path = descriptor.path.clone();
    let (format, sample_rate, max_block_frames) =
        (descriptor.format, sample_rate, max_block_frames);
    guard::guarded(&path, "instantiate", move || match format {
        PluginFormat::Clap => Ok(Box::new(clap::instantiate(
            descriptor,
            sample_rate,
            max_block_frames,
        )?) as Box<dyn PluginInstance>),
        PluginFormat::Vst3 => Ok(Box::new(vst3::instantiate(
            descriptor,
            sample_rate,
            max_block_frames,
        )?) as Box<dyn PluginInstance>),
        PluginFormat::Vst2 => Ok(Box::new(vst2::instantiate(
            descriptor,
            sample_rate,
            max_block_frames,
        )?) as Box<dyn PluginInstance>),
    })
    .and_then(|instance| instance)
}

/// Instantiate a plugin split into an RT-thread [`PluginInstance`] and an
/// STA/control-thread [`PluginController`] connected via lockless `rtrb` queues.
pub fn instantiate_split(
    descriptor: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<SplitPluginPair, PluginError> {
    let path = descriptor.path.clone();
    let (format, sample_rate, max_block_frames) =
        (descriptor.format, sample_rate, max_block_frames);
    guard::guarded(&path, "instantiate_split", move || match format {
        PluginFormat::Clap => clap::instantiate_split(descriptor, sample_rate, max_block_frames),
        PluginFormat::Vst3 => vst3::instantiate_split(descriptor, sample_rate, max_block_frames),
        PluginFormat::Vst2 => vst2::instantiate_split(descriptor, sample_rate, max_block_frames),
    })
    .and_then(|pair| pair)
}
