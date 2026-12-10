//! VST3 control-side surface, split out of [`super`]: the
//! [`PluginController`] implementation for [`super::Vst3Controller`] — the
//! editor lifecycle over `IPlugView`, state transfer over the host
//! `IBStream`, preset/parameter queries — and binary scanning of VST3
//! factories for descriptors.

use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use super::abi::*;
use super::host_objects::{BStreamObject, PLUG_FRAME_VTABLE, PlugFrameObject};
use super::{Vst3Controller, cid_to_hex, cstr8, load_factory};
use crate::{
    editor::{EditorHostCallbacks, EditorSize, PluginController, RawWindowHandle},
    guard::guarded,
    instance::PluginInstance,
    spec::{PluginBusLayout, PluginDescriptor, PluginError, PluginFormat, PluginParameterSpec},
};

impl PluginController for Vst3Controller {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.core.descriptor
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &self.core.parameters
    }

    fn has_editor(&self) -> bool {
        !self.core.controller.is_null()
    }

    fn is_editor_open(&self) -> bool {
        self.editor_open
    }

    fn open_editor(
        &mut self,
        parent: RawWindowHandle,
        scale: f32,
        callbacks: Arc<dyn EditorHostCallbacks>,
    ) -> Result<EditorSize, PluginError> {
        if self.core.controller.is_null() {
            return Err(PluginError::Init(
                "VST3 plugin exposes no IEditController".into(),
            ));
        }
        if self.editor_open {
            self.close_editor();
        }
        // SAFETY: `self.core.handler` lives for the lifetime of `Vst3Core`.
        let handler = unsafe { &*self.core.handler };
        *handler.callbacks.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::clone(&callbacks));

        let controller = self.core.controller;
        let result = guarded(
            &self.core.descriptor.path.clone(),
            "vst3 createView",
            || {
                // SAFETY: live controller on the control/STA thread.
                let view = unsafe {
                    IEditController::create_view(controller, K_VIEW_TYPE_EDITOR.as_ptr().cast())
                };
                if view.is_null() {
                    return Err(PluginError::Init("VST3 createView returned null".into()));
                }
                // SAFETY: live view returned from createView.
                let supported = unsafe {
                    IPlugView::is_platform_type_supported(
                        view,
                        K_PLATFORM_TYPE_HWND.as_ptr().cast(),
                    )
                };
                if supported != K_RESULT_OK {
                    unsafe { IPlugView::release(view) };
                    return Err(PluginError::Init(
                        "VST3 editor view does not support HWND".into(),
                    ));
                }
                let plug_frame = Box::into_raw(Box::new(PlugFrameObject {
                    iface: IPlugFrame {
                        vtable: &PLUG_FRAME_VTABLE,
                    },
                    refs: AtomicU32::new(1),
                    callbacks: Mutex::new(Some(callbacks)),
                }));
                // SAFETY: live view and live plug_frame; detached in close_editor.
                unsafe {
                    let _ = IPlugView::set_frame(view, plug_frame.cast());
                }
                let scale_support = unsafe {
                    IPlugView::query_interface_as::<IPlugViewContentScaleSupport>(
                        view,
                        &I_PLUG_VIEW_CONTENT_SCALE_SUPPORT_IID,
                    )
                };
                if !scale_support.is_null() {
                    unsafe {
                        let _ = IPlugViewContentScaleSupport::set_content_scale_factor(
                            scale_support,
                            scale.max(0.5),
                        );
                    }
                }
                let mut rect = ViewRect::default();
                // SAFETY: live view; writable ViewRect.
                let has_size = unsafe { IPlugView::get_size(view, &mut rect) } == K_RESULT_OK;
                let attached = unsafe {
                    IPlugView::attached(view, parent.0, K_PLATFORM_TYPE_HWND.as_ptr().cast())
                };
                if attached != K_RESULT_OK {
                    unsafe {
                        let _ = IPlugView::set_frame(view, std::ptr::null_mut());
                        if !scale_support.is_null() {
                            IPlugViewContentScaleSupport::release(scale_support);
                        }
                        IPlugView::release(view);
                        drop(Box::from_raw(plug_frame));
                    }
                    return Err(PluginError::Init(format!(
                        "VST3 IPlugView::attached returned 0x{attached:08X}"
                    )));
                }
                let mut post_rect = ViewRect::default();
                if unsafe { IPlugView::get_size(view, &mut post_rect) } == K_RESULT_OK
                    && post_rect.width() > 0
                    && post_rect.height() > 0
                {
                    rect = post_rect;
                }
                let width = if has_size || rect.width() > 0 {
                    rect.width().max(100)
                } else {
                    640
                };
                let height = if has_size || rect.height() > 0 {
                    rect.height().max(80)
                } else {
                    480
                };
                self.view = view;
                self.scale_support = scale_support;
                self.plug_frame = plug_frame;
                self.editor_open = true;
                Ok(EditorSize { width, height })
            },
        );
        match result {
            Ok(inner) => inner,
            Err(err) => {
                *handler.callbacks.lock().unwrap_or_else(|p| p.into_inner()) = None;
                Err(err)
            }
        }
    }

    fn close_editor(&mut self) {
        let view = self.view;
        let scale_support = self.scale_support;
        let plug_frame = self.plug_frame;
        let was_open = self.editor_open;
        self.view = std::ptr::null_mut();
        self.scale_support = std::ptr::null_mut();
        self.plug_frame = std::ptr::null_mut();
        self.editor_open = false;

        if !view.is_null() {
            let _ = guarded(&self.core.descriptor.path, "vst3 close view", || unsafe {
                if was_open {
                    let _ = IPlugView::removed(view);
                }
                let _ = IPlugView::set_frame(view, std::ptr::null_mut());
                if !scale_support.is_null() {
                    IPlugViewContentScaleSupport::release(scale_support);
                }
                IPlugView::release(view);
            });
        } else if !scale_support.is_null() {
            unsafe { IPlugViewContentScaleSupport::release(scale_support) };
        }
        if !plug_frame.is_null() {
            // SAFETY: view is detached and released before freeing plug_frame.
            unsafe { drop(Box::from_raw(plug_frame)) };
        }
        // SAFETY: `self.core.handler` lives for the lifetime of `Vst3Core`.
        let handler = unsafe { &*self.core.handler };
        *handler.callbacks.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn set_editor_scale(&mut self, scale: f32) -> Result<Option<EditorSize>, PluginError> {
        if !self.editor_open || self.view.is_null() || self.scale_support.is_null() {
            return Ok(None);
        }
        guarded(&self.core.descriptor.path, "vst3 set_scale", || unsafe {
            let _ = IPlugViewContentScaleSupport::set_content_scale_factor(
                self.scale_support,
                scale.max(0.5),
            );
            let mut rect = ViewRect::default();
            if IPlugView::get_size(self.view, &mut rect) == K_RESULT_OK
                && rect.width() > 0
                && rect.height() > 0
            {
                Some(EditorSize {
                    width: rect.width().max(100),
                    height: rect.height().max(80),
                })
            } else {
                None
            }
        })
    }

    fn resize_editor(&mut self, size: EditorSize) -> Result<EditorSize, PluginError> {
        if !self.editor_open || self.view.is_null() {
            return Ok(size);
        }
        guarded(&self.core.descriptor.path, "vst3 resize", || unsafe {
            if IPlugView::can_resize(self.view) != K_RESULT_OK {
                let mut rect = ViewRect::default();
                if IPlugView::get_size(self.view, &mut rect) == K_RESULT_OK
                    && rect.width() > 0
                    && rect.height() > 0
                {
                    return EditorSize {
                        width: rect.width().max(100),
                        height: rect.height().max(80),
                    };
                }
                return size;
            }
            let mut rect = ViewRect {
                left: 0,
                top: 0,
                right: size.width.max(100) as i32,
                bottom: size.height.max(80) as i32,
            };
            let _ = IPlugView::check_size_constraint(self.view, &mut rect);
            let _ = IPlugView::on_size(self.view, &mut rect);
            EditorSize {
                width: rect.width().max(100),
                height: rect.height().max(80),
            }
        })
    }

    fn idle(&mut self) {}

    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        // Control-side FFI: guarded so a plugin panic becomes an error.
        guarded(&self.core.descriptor.path, "vst3 state save", || {
            let mut component_bytes = Vec::new();
            {
                let mut stream = BStreamObject::writer(&mut component_bytes);
                // SAFETY: live component; stream valid for this call.
                let result =
                    unsafe { IComponent::get_state(self.core.component, stream.stream_mut()) };
                if result != K_RESULT_OK {
                    if result != K_NOT_IMPLEMENTED && result != K_RESULT_FALSE {
                        return Err(PluginError::State("component getState failed".into()));
                    }
                    component_bytes.clear();
                }
            }
            let mut controller_bytes = Vec::new();
            if !self.core.controller.is_null() {
                let mut stream = BStreamObject::writer(&mut controller_bytes);
                // SAFETY: live controller; stream valid for this call.
                let result = unsafe {
                    IEditController::get_state(self.core.controller, stream.stream_mut())
                };
                if result != K_RESULT_OK {
                    if result != K_NOT_IMPLEMENTED && result != K_RESULT_FALSE {
                        return Err(PluginError::State(format!(
                            "controller getState returned 0x{result:08X}"
                        )));
                    }
                    controller_bytes.clear();
                }
            }
            if component_bytes.is_empty() && controller_bytes.is_empty() {
                return Ok(None);
            }
            let mut blob = Vec::with_capacity(8 + component_bytes.len() + controller_bytes.len());
            blob.extend_from_slice(&(component_bytes.len() as u32).to_le_bytes());
            blob.extend_from_slice(&component_bytes);
            blob.extend_from_slice(&(controller_bytes.len() as u32).to_le_bytes());
            blob.extend_from_slice(&controller_bytes);
            Ok(Some(blob))
        })
        .and_then(|outcome| outcome)
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        // Control-side FFI: guarded so a plugin panic becomes an error.
        guarded(
            &self.core.descriptor.path.clone(),
            "vst3 state load",
            || self.apply_state(state),
        )
        .and_then(|outcome| outcome)
    }

    fn preset_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn select_preset(&mut self, index: u32) -> Result<(), PluginError> {
        Err(PluginError::State(format!(
            "VST3 plugin exposes no factory preset at index {index}"
        )))
    }

    fn parameter_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        guarded(
            &self.core.descriptor.path,
            "vst3 getParamNormalized",
            || {
                if self.core.controller.is_null() {
                    return None;
                }
                // SAFETY: live controller; only called on the control side.
                Some(unsafe { IEditController::get_param_normalized(self.core.controller, id) })
            },
        )
    }

    fn take_state_dirty(&mut self) -> bool {
        // SAFETY: `self.core.handler` stays live for the lifetime of `Vst3Core`.
        unsafe { &*self.core.handler }
            .dirty
            .swap(false, Ordering::AcqRel)
    }

    fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>) {
        self.close_editor();
        self._audio = Some(audio);
        self._audio = None;
    }
}

impl Vst3Controller {
    /// Restore both state segments; see the trait method for the contract.
    fn apply_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        let (component_bytes, rest) = split_segment(state)?;
        let (controller_bytes, _) = split_segment(rest)?;
        {
            let mut stream = BStreamObject::reader(component_bytes);
            // SAFETY: live component; stream valid for this call.
            let result = unsafe { IComponent::set_state(self.core.component, stream.stream_mut()) };
            if result != K_RESULT_OK && result != K_NOT_IMPLEMENTED && result != K_RESULT_FALSE {
                return Err(PluginError::State("component setState failed".into()));
            }
        }
        if !self.core.controller.is_null() && !component_bytes.is_empty() {
            let mut stream = BStreamObject::reader(component_bytes);
            // SAFETY: live controller; stream valid for this call.
            let result = unsafe {
                IEditController::set_component_state(self.core.controller, stream.stream_mut())
            };
            if result != K_RESULT_OK && result != K_NOT_IMPLEMENTED && result != K_RESULT_FALSE {
                return Err(PluginError::State(format!(
                    "controller setComponentState returned 0x{result:08X}"
                )));
            }
        }
        if !self.core.controller.is_null() && !controller_bytes.is_empty() {
            let mut stream = BStreamObject::reader(controller_bytes);
            // SAFETY: live controller; stream valid for this call.
            if unsafe { IEditController::set_state(self.core.controller, stream.stream_mut()) }
                != K_RESULT_OK
            {
                return Err(PluginError::State("controller setState failed".into()));
            }
        }
        Ok(())
    }
}

/// Split one `[u32 len][bytes]` framing segment off the front of `blob`,
/// returning `(segment, remainder)`.
fn split_segment(blob: &[u8]) -> Result<(&[u8], &[u8]), PluginError> {
    let length = blob
        .get(..4)
        .map(|prefix| u32::from_le_bytes(prefix.try_into().expect("four bytes")) as usize)
        .ok_or_else(|| PluginError::State("state blob truncated".into()))?;
    blob.get(4..4 + length)
        .map(|segment| (segment, &blob[4 + length..]))
        .ok_or_else(|| PluginError::State("state blob segment overruns".into()))
}

/// Scan every Audio Module Class in a VST3 binary (or bundle binary).
pub(crate) fn scan_descriptors(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let (_module, factory) = load_factory(path)?;
    // SAFETY: live factory; the upgrade is optional.
    let factory2 = unsafe { IPluginFactory::query_factory2(factory) };
    // SAFETY: live factory.
    let count = unsafe { IPluginFactory::count_classes(factory) };
    let mut descriptors = Vec::new();
    for index in 0..count {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        // SAFETY: live factory; writable buffer.
        if unsafe { IPluginFactory::get_class_info(factory, index, &mut info) } != K_RESULT_OK {
            continue;
        }
        if cstr8(&info.category) != VST_AUDIO_EFFECT_CLASS {
            continue;
        }
        let mut vendor = String::new();
        let mut version = String::new();
        let mut is_synth = false;
        let mut categories = Vec::new();
        if !factory2.is_null() {
            let mut info2: PClassInfo2 = unsafe { std::mem::zeroed() };
            // SAFETY: live factory2; writable buffer.
            if unsafe { IPluginFactory2::get_class_info2(factory2, index, &mut info2) }
                == K_RESULT_OK
            {
                vendor = cstr8(&info2.vendor);
                version = cstr8(&info2.version);
                let subcategories = cstr8(&info2.sub_categories);
                categories = subcategories
                    .split('|')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                is_synth = categories.iter().any(|s| s == VST_INSTRUMENT_SUBCATEGORY);
            }
        }
        descriptors.push(PluginDescriptor {
            format: PluginFormat::Vst3,
            path: path.to_path_buf(),
            id: cid_to_hex(&info.cid),
            name: cstr8(&info.name),
            vendor,
            version,
            // Bus layouts need an instantiated component; scanning reports
            // a stereo default and the live descriptor carries the truth.
            input_channels: 2,
            output_channels: 2,
            is_synth,
            has_editor: false,
            categories,
            buses: PluginBusLayout::default(),
        });
    }
    // SAFETY: the factory2 pointer, when non-null, holds one reference.
    if !factory2.is_null() {
        unsafe { IPluginFactory2::release(factory2) };
    }
    Ok(descriptors)
}
