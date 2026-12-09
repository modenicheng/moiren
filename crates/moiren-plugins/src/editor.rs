//! Split plugin control/GUI and realtime audio contracts.
//!
//! Live plugin instances split into two halves when hosted with a GUI:
//! - [`PluginInstance`] (`Send`, RT-safe `process()`): driven by the engine's
//!   realtime audio thread and returned to [`PluginController::reclaim_audio`]
//!   at retirement.
//! - [`PluginController`] (`!Send`): pinned to the host control/STA UI thread,
//!   owning native editor views, state load/save, presets, and idle/callback
//!   pumps while sharing lockless `rtrb` SPSC queues with the audio half.

use std::{ffi::c_void, sync::Arc};

use crate::{
    PluginDescriptor, PluginError, PluginInstance, PluginParamEvent, PluginParameterSpec,
    PluginProcessError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginInstanceId(pub u64);

/// Platform-neutral native parent window handle (`HWND` on Windows).
///
/// # Safety
/// The inner handle must remain a valid native window handle for the duration
/// of [`PluginController::open_editor`] through [`PluginController::close_editor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawWindowHandle(pub *mut c_void);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorSize {
    pub width: u32,
    pub height: u32,
}

/// Host callbacks invoked by a hosted plugin GUI/controller.
pub trait EditorHostCallbacks: Send + Sync {
    /// Plugin requests resizing its host container window. Returns `true` if
    /// the host accepted/applied the requested physical or logical size.
    fn request_resize(&self, size: EditorSize) -> bool;
    /// Plugin controller modified state/parameters from the UI thread.
    fn mark_dirty(&self);
    /// Plugin requested an asynchronous `idle()` / `on_main_thread()` turn.
    fn request_callback(&self);
}

#[derive(Default)]
pub struct NoopEditorCallbacks;

impl EditorHostCallbacks for NoopEditorCallbacks {
    fn request_resize(&self, _size: EditorSize) -> bool {
        false
    }
    fn mark_dirty(&self) {}
    fn request_callback(&self) {}
}

/// Control/STA-thread owner of a plugin instance.
///
/// Intentionally `!Send`: plugins with native `HWND`/`IPlugView` views have
/// STA thread affinity, so keeping controllers `!Send` enforces at compile time
/// that instantiation with GUI remains pinned to the UI thread.
pub trait PluginController {
    fn descriptor(&self) -> &PluginDescriptor;
    fn parameters(&self) -> &[PluginParameterSpec];
    fn has_editor(&self) -> bool;
    fn is_editor_open(&self) -> bool;
    fn open_editor(
        &mut self,
        parent: RawWindowHandle,
        scale: f32,
        callbacks: Arc<dyn EditorHostCallbacks>,
    ) -> Result<EditorSize, PluginError>;
    fn close_editor(&mut self);
    fn set_editor_scale(&mut self, scale: f32) -> Result<Option<EditorSize>, PluginError>;
    fn resize_editor(&mut self, size: EditorSize) -> Result<EditorSize, PluginError>;
    fn idle(&mut self);
    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError>;
    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError>;
    fn preset_names(&self) -> Vec<String>;
    fn select_preset(&mut self, index: u32) -> Result<(), PluginError>;
    fn parameter_value(&self, id: u32) -> Result<Option<f64>, PluginError>;
    fn take_state_dirty(&mut self) -> bool;
    /// Close any open editor and rejoin/drop the retired audio half prior to
    /// controller deactivation and teardown on the control/STA thread.
    fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>);
}

pub type SplitPluginPair = (Box<dyn PluginInstance>, Box<dyn PluginController>);

/// Unified `PluginInstance` wrapper around `(Audio, Controller)` for callers
/// that use the single-owner [`crate::instantiate`] entry point (never opening a GUI).
pub(crate) struct SplitPluginInstance<A: PluginInstance + 'static, C: PluginController> {
    audio: Option<A>,
    controller: C,
}

impl<A: PluginInstance + 'static, C: PluginController> SplitPluginInstance<A, C> {
    pub(crate) fn new(audio: A, controller: C) -> Self {
        Self {
            audio: Some(audio),
            controller,
        }
    }
}

// SAFETY: `SplitPluginInstance` never opens a native GUI view (`open_editor`),
// so single-owner `instantiate()` instances uphold each backend's invariant
// ("used by at most one thread at a time") and rejoin audio+controller in Drop.
unsafe impl<A: PluginInstance + 'static, C: PluginController> Send for SplitPluginInstance<A, C> {}

impl<A: PluginInstance + 'static, C: PluginController> Drop for SplitPluginInstance<A, C> {
    fn drop(&mut self) {
        if let Some(audio) = self.audio.take() {
            self.controller.reclaim_audio(Box::new(audio));
        }
    }
}

impl<A: PluginInstance + 'static, C: PluginController> PluginInstance
    for SplitPluginInstance<A, C>
{
    fn descriptor(&self) -> &PluginDescriptor {
        self.audio
            .as_ref()
            .map(PluginInstance::descriptor)
            .unwrap_or_else(|| self.controller.descriptor())
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        self.controller.parameters()
    }

    fn parameter_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        self.controller.parameter_value(id)
    }

    fn latency_frames(&self) -> u32 {
        self.audio
            .as_ref()
            .map_or(0, PluginInstance::latency_frames)
    }

    fn process(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        self.audio
            .as_mut()
            .expect("audio half stays present until Drop")
            .process(inputs, outputs, events)
    }

    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        self.controller.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        self.controller.load_state(state)
    }

    fn preset_names(&self) -> Vec<String> {
        self.controller.preset_names()
    }

    fn select_preset(&mut self, index: u32) -> Result<(), PluginError> {
        self.controller.select_preset(index)
    }
}
