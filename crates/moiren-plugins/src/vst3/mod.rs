//! VST3 backend: the instantiation lifecycle and the realtime instance.
//!
//! Split across submodules: `host_objects` holds the preallocated host-side
//! COM objects (`IHostApplication`, `IComponentHandler`,
//! `IParameterChanges`/`IParamValueQueue`, `IBStream`), `controller` the
//! control-side editor/state surface and descriptor scanning, and `message`
//! the host-side VST3 messages.
//!
//! Host objects are preallocated with the instance and freed with it; their
//! refcounts never trigger deletion. The parameter-change container is
//! written field-directly before each `process` call (no FFI round trip, no
//! allocation); the plugin only reads it through the vtable during the call.

use std::{
    ffi::c_void,
    marker::PhantomData,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32},
    },
};

use libloading::Library;
use rtrb::{Consumer, RingBuffer};

pub mod abi;
pub mod buses;
mod controller;
mod host_objects;
mod message;

use crate::{
    // `PluginController` stays in scope for the `Drop` impl's `close_editor`.
    editor::{PluginController, SplitPluginInstance, SplitPluginPair},
    instance::{PluginInstance, PluginProcessAudio},
    module::{SharedModule, acquire_module},
    spec::{
        PluginBusLayout, PluginDescriptor, PluginError, PluginFormat, PluginParamEvent,
        PluginParameterSpec, PluginProcessError,
    },
};
use abi::*;
pub(crate) use controller::scan_descriptors;
use host_objects::{COMPONENT_HANDLER_VTABLE, HOST_APP_VTABLE, PARAM_CHANGES_VTABLE, QueueObject};
use host_objects::{ComponentHandlerObject, HostAppObject, ParamChangesObject, PlugFrameObject};

const GET_PLUGIN_FACTORY_SYMBOL: &[u8] = b"GetPluginFactory";
const INIT_DLL_SYMBOL: &[u8] = b"InitDll";
const EXIT_DLL_SYMBOL: &[u8] = b"ExitDll";
/// Changed-parameter events fitting one block; extra diffs are dropped
/// (documented MVP behavior, in line with the engine's event budget).
const MIN_PARAM_QUEUES: usize = 128;
/// Sample-accurate headroom per queue; the host writes one point per block.
const POINTS_PER_QUEUE: usize = 2;

/// Optional module-level `InitDll`/`ExitDll` pair. The SDK's host guide
/// requires `InitDll` before the first `GetPluginFactory` and `ExitDll`
/// after the last module use; plugins that set up process-global state
/// there can refuse to create components when it is skipped. The shared
/// module loader runs this exactly once per actual load and the returned
/// `ExitDll` when the last handle drops.
fn vst3_module_init(library: &Library) -> Result<Option<unsafe extern "C" fn()>, PluginError> {
    // SAFETY: module-level entry points are plain functions on the freshly
    // loaded module; the SDK declares `bool InitDll()` and `void ExitDll()`.
    unsafe {
        if let Ok(init) = library.get::<unsafe extern "C" fn() -> bool>(INIT_DLL_SYMBOL)
            && !init()
        {
            return Err(PluginError::Init("module InitDll failed".into()));
        }
        Ok(library
            .get::<unsafe extern "C" fn()>(EXIT_DLL_SYMBOL)
            .ok()
            .map(|exit| *exit))
    }
}

fn load_factory(path: &Path) -> Result<(Arc<SharedModule>, *mut IPluginFactory), PluginError> {
    let module = acquire_module(path, vst3_module_init)?;
    // SAFETY: the symbol value is copied out; the module handle keeps the
    // library mapped, so the factory stays valid for the module's lifetime.
    let entry = unsafe {
        module
            .library
            .get::<unsafe extern "system" fn() -> *mut IPluginFactory>(GET_PLUGIN_FACTORY_SYMBOL)
    }
    .map_err(|_| PluginError::Entry("GetPluginFactory symbol missing".into()))?;
    // SAFETY: calling the entry on the live module returns the factory.
    let factory = unsafe { (*entry)() };
    if factory.is_null() {
        return Err(PluginError::Entry("GetPluginFactory returned null".into()));
    }
    Ok((module, factory))
}

fn cstr8(raw: &[std::os::raw::c_char]) -> String {
    let bytes = raw.iter().map(|&c| c as u8).collect::<Vec<_>>();
    std::ffi::CStr::from_bytes_until_nul(&bytes)
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn utf16_to_string(text: &String128) -> String {
    let len = text
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

fn cid_to_hex(cid: &TUID) -> String {
    cid.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn hex_to_cid(text: &str) -> Option<TUID> {
    let bytes = text.as_bytes();
    if bytes.len() != 32 || !bytes.iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut cid = [0u8; 16];
    for (slot, pair) in cid.iter_mut().zip(bytes.as_chunks::<2>().0) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        *slot = ((high << 4) | low) as u8;
    }
    Some(cid)
}

/// Whether an advisory lifecycle call (`setupProcessing`, `setActive`,
/// `setProcessing`) failed. `kNotImplemented` is accepted: the VST3 SDK's
/// own `ComponentBase`/`AudioEffect` base implementations return it for
/// these methods, so it means "the plugin ignores this call", not failure.
/// Real hosts (JUCE ignores the return entirely) continue processing.
fn declined_lifecycle(result: i32) -> bool {
    result != K_RESULT_OK && result != K_NOT_IMPLEMENTED
}

// ---------------------------------------------------------------------------
// Host COM objects (`IHostApplication`, `IComponentHandler`, `IPlugFrame`,
// parameter changes/queues, `IBStream`) live in `host_objects.rs`; the
// control-side controller/editor surface and descriptor scanning live in
// `controller.rs`; host-side VST3 messages live in `message.rs`.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Instance
// ---------------------------------------------------------------------------

pub(crate) struct Vst3Core {
    descriptor: PluginDescriptor,
    parameters: Vec<PluginParameterSpec>,
    /// Keeps the library mapped through teardown; never dereferenced.
    _module: Arc<SharedModule>,
    component: *mut IComponent,
    audio: *mut IAudioProcessor,
    /// Null when the plugin exposes no controller.
    controller: *mut IEditController,
    /// True when the controller is a separate object (needs its own
    /// initialize/terminate); false when it is the component itself.
    controller_is_separate: bool,
    host: *mut HostAppObject,
    handler: *mut ComponentHandlerObject,
    /// Connection-point pair linking the component to a separate
    /// controller; null when either side lacks IConnectionPoint. Each
    /// pointer holds one reference, released in Drop after disconnect.
    component_connection: *mut IConnectionPoint,
    controller_connection: *mut IConnectionPoint,
    latency: u32,
}

unsafe impl Send for Vst3Core {}
unsafe impl Sync for Vst3Core {}

impl Drop for Vst3Core {
    fn drop(&mut self) {
        // SAFETY: construction completed and both Audio + Controller halves have
        // rejoined/dropped (editor closed); the documented shutdown order runs
        // before freeing plugin/host objects (changes/out_changes belong to Vst3Audio).
        unsafe {
            IAudioProcessor::set_processing(self.audio, 0);
            IComponent::set_active(self.component, 0);
            if !self.controller.is_null() {
                IEditController::set_component_handler(self.controller, std::ptr::null_mut());
            }
            if self.controller_is_separate {
                if !self.component_connection.is_null() && !self.controller_connection.is_null() {
                    // SAFETY: both sides are still live connection points.
                    IConnectionPoint::disconnect(
                        self.controller_connection,
                        self.component_connection,
                    );
                    IConnectionPoint::disconnect(
                        self.component_connection,
                        self.controller_connection,
                    );
                }
                if !self.component_connection.is_null() {
                    IConnectionPoint::release(self.component_connection);
                }
                if !self.controller_connection.is_null() {
                    IConnectionPoint::release(self.controller_connection);
                }
                IEditController::terminate(self.controller);
            }
            IComponent::terminate(self.component);
            release_plugin_objects(self.controller, self.audio, self.component);
            free_host_objects(
                self.host,
                self.handler,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

pub(crate) struct Vst3Audio {
    core: Arc<Vst3Core>,
    changes: *mut ParamChangesObject,
    /// The process call's mandatory outputParameterChanges sink; the plugin
    /// fills it via addParameterData and the host only resets its length.
    out_changes: *mut ParamChangesObject,
    /// Owns the queue array `changes.queues` points into; drops after the
    /// Drop body, so the queues outlive every plugin call. Never read.
    _queues_storage: Box<[QueueObject]>,
    /// Owns the queue array `out_changes.queues` points into. Never read.
    _out_queues_storage: Box<[QueueObject]>,
    input_ptrs: Box<[*mut f32]>,
    output_ptrs: Box<[*mut f32]>,
    input_buses: Box<[AudioBusBuffers]>,
    output_buses: Box<[AudioBusBuffers]>,
    ui_to_rt: Consumer<PluginParamEvent>,
}

// Single-thread-at-a-time use on the engine RT thread; queues and host-side
// changes boxes outlive every call and are freed on Drop.
unsafe impl Send for Vst3Audio {}

impl Drop for Vst3Audio {
    fn drop(&mut self) {
        // SAFETY: host/handler belong to Vst3Core; only changes/out_changes are owned here.
        unsafe {
            free_host_objects(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                self.changes,
                self.out_changes,
            );
        }
    }
}

pub(crate) struct Vst3Controller {
    core: Arc<Vst3Core>,
    view: *mut IPlugView,
    scale_support: *mut IPlugViewContentScaleSupport,
    plug_frame: *mut PlugFrameObject,
    editor_open: bool,
    _audio: Option<Box<dyn PluginInstance>>,
    _not_send: PhantomData<*mut ()>,
}

/// Release every plugin pointer acquired by [`instantiate`], in reverse
/// acquisition order. SAFETY: each pointer must be live exactly once.
unsafe fn release_plugin_objects(
    controller: *mut IEditController,
    audio: *mut IAudioProcessor,
    component: *mut IComponent,
) {
    unsafe {
        if !controller.is_null() {
            IEditController::release(controller);
        }
        if !audio.is_null() {
            IAudioProcessor::release(audio);
        }
        if !component.is_null() {
            IComponent::release(component);
        }
    }
}

/// Free the host-side boxes. SAFETY: each pointer must come from
/// Box::into_raw and be unused afterwards.
unsafe fn free_host_objects(
    host: *mut HostAppObject,
    handler: *mut ComponentHandlerObject,
    changes: *mut ParamChangesObject,
    out_changes: *mut ParamChangesObject,
) {
    unsafe {
        if !host.is_null() {
            drop(Box::from_raw(host));
        }
        if !handler.is_null() {
            drop(Box::from_raw(handler));
        }
        if !changes.is_null() {
            drop(Box::from_raw(changes));
        }
        if !out_changes.is_null() {
            drop(Box::from_raw(out_changes));
        }
    }
}

/// Number of channels in the first main audio bus, or zero if absent.
/// SAFETY: `component` must be initialized.
unsafe fn main_audio_channels(component: *mut IComponent, direction: i32) -> i32 {
    let count = unsafe { IComponent::get_bus_count(component, MEDIA_TYPE_AUDIO, direction) };
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    for index in 0..count {
        // SAFETY: live component; writable info buffer.
        if unsafe {
            IComponent::get_bus_info(component, MEDIA_TYPE_AUDIO, direction, index, &mut info)
        } == K_RESULT_OK
            && info.bus_type == BUS_TYPE_MAIN
        {
            return info.channel_count;
        }
    }
    0
}

pub(crate) fn instantiate(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<impl PluginInstance + use<>, PluginError> {
    let (audio, controller) = instantiate_split_typed(source, sample_rate, max_block_frames)?;
    Ok(SplitPluginInstance::new(audio, controller))
}

pub(crate) fn instantiate_split(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<SplitPluginPair, PluginError> {
    let (audio, controller) = instantiate_split_typed(source, sample_rate, max_block_frames)?;
    Ok((Box::new(audio), Box::new(controller)))
}

fn instantiate_split_typed(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<(Vst3Audio, Vst3Controller), PluginError> {
    let (module, factory) = load_factory(&source.path)?;
    let Some(cid) = hex_to_cid(&source.id) else {
        return Err(PluginError::Entry(format!(
            "descriptor id {:?} is not a 32-digit class CID",
            source.id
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

    let (ui_param_tx, ui_param_rx) = RingBuffer::<PluginParamEvent>::new(512);
    let host = Box::into_raw(Box::new(HostAppObject {
        iface: IHostApplication {
            vtable: &HOST_APP_VTABLE,
        },
        refs: AtomicU32::new(1),
    }));
    let handler = Box::into_raw(Box::new(ComponentHandlerObject {
        iface: IComponentHandler {
            vtable: &COMPONENT_HANDLER_VTABLE,
        },
        refs: AtomicU32::new(1),
        ui_to_rt: Mutex::new(ui_param_tx),
        callbacks: Mutex::new(None),
        dirty: AtomicBool::new(false),
    }));

    // Every failure below releases the plugin pointers and host boxes.
    let unwind = |audio: *mut IAudioProcessor,
                  component: *mut IComponent,
                  controller: *mut IEditController,
                  component_connection: *mut IConnectionPoint,
                  controller_connection: *mut IConnectionPoint,
                  error: PluginError|
     -> PluginError {
        // SAFETY: all pointers were acquired above and are live; the RT
        // plumbing (changes boxes) is allocated only after these checks.
        unsafe {
            release_plugin_objects(controller, audio, component);
            if !component_connection.is_null() {
                IConnectionPoint::release(component_connection);
            }
            if !controller_connection.is_null() {
                IConnectionPoint::release(controller_connection);
            }
            free_host_objects(host, handler, std::ptr::null_mut(), std::ptr::null_mut());
        }
        error
    };

    // SAFETY: live component; the host context object is our application.
    // The SDK lifecycle initializes the component before the controller is
    // discovered.
    let result = unsafe { IComponent::initialize(component, host.cast()) };
    if result != K_RESULT_OK {
        return Err(unwind(
            audio,
            component,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            PluginError::Init(format!("IComponent::initialize returned 0x{result:08X}")),
        ));
    }

    // The component owns the bus layout. Check it before creating or
    // connecting an edit controller for a class we cannot route.
    let (input_channels, output_channels) = unsafe {
        (
            main_audio_channels(component, BUS_DIRECTION_INPUT),
            main_audio_channels(component, BUS_DIRECTION_OUTPUT),
        )
    };
    if input_channels <= 0 || input_channels != output_channels {
        // SAFETY: initialize succeeded and no controller or connection exists yet.
        unsafe { IComponent::terminate(component) };
        return Err(unwind(
            audio,
            component,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            PluginError::NoAudioPorts {
                input: input_channels.max(0) as u32,
                output: output_channels.max(0) as u32,
            },
        ));
    }

    // Design 27 §4.2.3: describe the buses beyond the main pair while the
    // component is initialized — after `initialize`, before
    // `setupProcessing`, the lifecycle window where bus arrangements are
    // settable. Discovery is metadata-only here: the activation loop below
    // and the RT plumbing stay untouched, so plugins without auxiliary
    // buses see no difference. A failed discovery must not fail a plugin
    // that would otherwise load (R-am): log it and keep the empty layout,
    // which is exactly what hosts recorded before discovery existed.
    // SAFETY: live initialized component/processor pair; `initialize`
    // succeeded above and nothing terminated it since.
    let discovered = unsafe { buses::discover_buses(&source.path, component, audio) };
    let bus_layout = match discovered {
        Ok(discovered) => discovered.layout,
        Err(error) => {
            eprintln!(
                "vst3 bus discovery failed for {}: {error}; continuing with no auxiliary buses",
                source.name
            );
            PluginBusLayout::default()
        }
    };

    // Controller: a separate class when the component names one, otherwise
    // the component's own IEditController interface.
    let mut controller: *mut IEditController = std::ptr::null_mut();
    let mut controller_is_separate = false;
    let mut controller_cid = [0u8; 16];
    // SAFETY: live component; writable CID buffer.
    if unsafe { IComponent::get_controller_class_id(component, &mut controller_cid) } == K_RESULT_OK
    {
        let mut controller_obj: *mut c_void = std::ptr::null_mut();
        // SAFETY: live factory; the CID came from the component.
        if unsafe {
            IPluginFactory::create_instance(
                factory,
                &controller_cid,
                &I_EDIT_CONTROLLER_IID,
                &mut controller_obj,
            )
        } == K_RESULT_OK
            && !controller_obj.is_null()
        {
            controller = controller_obj as *mut IEditController;
            controller_is_separate = true;
        }
    }
    if controller.is_null() {
        // SAFETY: live component.
        controller = unsafe {
            IComponent::query_interface_as::<IEditController>(component, &I_EDIT_CONTROLLER_IID)
        };
    }
    if controller_is_separate {
        // SAFETY: live separate controller; same host context.
        if unsafe { IEditController::initialize(controller, host as *mut c_void) } != K_RESULT_OK {
            return Err(unwind(
                audio,
                component,
                controller,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                PluginError::Init("IEditController::initialize failed".into()),
            ));
        }
    }

    // Pair a separate controller with its component: JUCE's controller
    // binds its processor through IConnectionPoint and reports zero
    // parameters until both sides are connected. Each QI'd pointer keeps
    // one reference, released in Drop after the disconnect.
    let mut component_connection: *mut IConnectionPoint = std::ptr::null_mut();
    let mut controller_connection: *mut IConnectionPoint = std::ptr::null_mut();
    if controller_is_separate {
        // SAFETY: live initialized objects; the IIDs match the requests.
        component_connection = unsafe {
            IComponent::query_interface_as::<IConnectionPoint>(component, &I_CONNECTION_POINT_IID)
        };
        let mut controller_conn_obj: *mut c_void = std::ptr::null_mut();
        if unsafe {
            IEditController::query_interface(
                controller,
                &I_CONNECTION_POINT_IID,
                &mut controller_conn_obj,
            )
        } == K_RESULT_OK
            && !controller_conn_obj.is_null()
        {
            controller_connection = controller_conn_obj as *mut IConnectionPoint;
        }
        if component_connection.is_null() || controller_connection.is_null() {
            // One side has no connection point: there is nothing to pair.
            // SAFETY: drop whichever reference was acquired.
            unsafe {
                if !component_connection.is_null() {
                    IConnectionPoint::release(component_connection);
                }
                if !controller_connection.is_null() {
                    IConnectionPoint::release(controller_connection);
                }
            }
            component_connection = std::ptr::null_mut();
            controller_connection = std::ptr::null_mut();
        } else {
            // SAFETY: both pointers are live connection points.
            unsafe {
                IConnectionPoint::connect(component_connection, controller_connection);
                IConnectionPoint::connect(controller_connection, component_connection);
            }
        }
    }

    if !controller.is_null() {
        // SAFETY: live controller; the handler object is host-owned.
        unsafe { IEditController::set_component_handler(controller, handler as *mut c_void) };
    }

    // SAFETY: live processor; 32-bit floats are this host's only precision.
    if unsafe { IAudioProcessor::can_process_sample_size(audio, SYMBOLIC_SAMPLE_SIZE_32) }
        != K_RESULT_OK
    {
        return Err(unwind(
            audio,
            component,
            controller,
            component_connection,
            controller_connection,
            PluginError::Init("plugin refuses 32-bit processing".into()),
        ));
    }

    // Main buses: activate the main pair, silence every other audio bus.
    for direction in [BUS_DIRECTION_INPUT, BUS_DIRECTION_OUTPUT] {
        // SAFETY: initialized component; activation states are advisory.
        let count = unsafe { IComponent::get_bus_count(component, MEDIA_TYPE_AUDIO, direction) };
        for index in 0..count {
            // SAFETY: as above.
            unsafe {
                IComponent::activate_bus(
                    component,
                    MEDIA_TYPE_AUDIO,
                    direction,
                    index,
                    u8::from(direction_is_main(component, direction, index)),
                )
            };
        }
    }

    let mut setup = ProcessSetup {
        process_mode: PROCESS_MODE_REALTIME,
        symbolic_sample_size: SYMBOLIC_SAMPLE_SIZE_32,
        max_samples_per_block: max_block_frames.max(1) as i32,
        sample_rate,
    };
    // SAFETY: live processor; the setup matches the host's engine config.
    if declined_lifecycle(unsafe { IAudioProcessor::setup_processing(audio, &mut setup) }) {
        return Err(unwind(
            audio,
            component,
            controller,
            component_connection,
            controller_connection,
            PluginError::Init("setupProcessing failed".into()),
        ));
    }
    // SAFETY: live component/processor.
    unsafe {
        if declined_lifecycle(IComponent::set_active(component, 1)) {
            return Err(unwind(
                audio,
                component,
                controller,
                component_connection,
                controller_connection,
                PluginError::Init("setActive(true) failed".into()),
            ));
        }
        if declined_lifecycle(IAudioProcessor::set_processing(audio, 1)) {
            return Err(unwind(
                audio,
                component,
                controller,
                component_connection,
                controller_connection,
                PluginError::Init("setProcessing(true) failed".into()),
            ));
        }
    }

    // SAFETY: live controller (or none); writable info buffer per call.
    let parameters = if controller.is_null() {
        Vec::new()
    } else {
        let count = unsafe { IEditController::get_parameter_count(controller) }.clamp(0, 4096);
        let mut specs = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
            if unsafe { IEditController::get_parameter_info(controller, index, &mut info) }
                != K_RESULT_OK
            {
                continue;
            }
            if info.flags & (PARAM_IS_READ_ONLY | PARAM_IS_HIDDEN) != 0 {
                continue;
            }
            specs.push(PluginParameterSpec {
                id: info.id,
                name: utf16_to_string(&info.title),
                min: 0.0,
                max: 1.0,
                default: info.default_normalized_value.clamp(0.0, 1.0),
                automatable: info.flags & PARAM_CAN_AUTOMATE != 0,
                stepped: info.step_count > 0,
            });
        }
        specs
    };
    // SAFETY: live processor.
    let latency = unsafe { IAudioProcessor::get_latency_samples(audio) };

    let channels = output_channels as usize;
    let mut input_ptrs = vec![std::ptr::null_mut::<f32>(); channels].into_boxed_slice();
    let output_ptrs = vec![std::ptr::null_mut::<f32>(); channels].into_boxed_slice();
    // Box allocations never move, so the buffers' pointer tables stay valid
    // across the struct's moves; both bus buffers carry the same width.
    let input_buses = vec![AudioBusBuffers {
        num_channels: output_channels,
        silence_flags: 0,
        channel_buffers32: input_ptrs.as_mut_ptr(),
    }]
    .into_boxed_slice();
    let output_buses = vec![AudioBusBuffers {
        num_channels: output_channels,
        silence_flags: 0,
        channel_buffers32: output_ptrs.as_ptr() as *mut *mut f32,
    }]
    .into_boxed_slice();
    // Engine automation + queued GUI edits can arrive in one block.
    // Keep headroom above the exposed parameter count for concurrent gestures.
    let queue_capacity = (parameters.len() + 256).max(MIN_PARAM_QUEUES);
    let mut queues_storage: Box<[QueueObject]> = (0..queue_capacity)
        .map(|_| QueueObject::new())
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let queues = queues_storage.as_mut_ptr();
    let changes = Box::into_raw(Box::new(ParamChangesObject {
        iface: IParameterChanges {
            vtable: &PARAM_CHANGES_VTABLE,
        },
        refs: AtomicU32::new(1),
        queues,
        capacity: queue_capacity,
        active: 0,
    }));
    let mut out_queues_storage: Box<[QueueObject]> = (0..queue_capacity)
        .map(|_| QueueObject::new())
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let out_queues = out_queues_storage.as_mut_ptr();
    let out_changes = Box::into_raw(Box::new(ParamChangesObject {
        iface: IParameterChanges {
            vtable: &PARAM_CHANGES_VTABLE,
        },
        refs: AtomicU32::new(1),
        queues: out_queues,
        capacity: queue_capacity,
        active: 0,
    }));

    let descriptor = PluginDescriptor {
        format: PluginFormat::Vst3,
        path: source.path.clone(),
        id: source.id.clone(),
        name: source.name.clone(),
        vendor: source.vendor.clone(),
        version: source.version.clone(),
        input_channels: input_channels as u32,
        output_channels: output_channels as u32,
        is_synth: source.is_synth,
        has_editor: !controller.is_null(),
        categories: source.categories.clone(),
        buses: bus_layout,
    };

    let core = Arc::new(Vst3Core {
        descriptor,
        parameters,
        _module: module,
        component,
        audio,
        controller,
        controller_is_separate,
        host,
        handler,
        component_connection,
        controller_connection,
        latency,
    });
    let audio_half = Vst3Audio {
        core: Arc::clone(&core),
        changes,
        out_changes,
        _queues_storage: queues_storage,
        _out_queues_storage: out_queues_storage,
        input_ptrs,
        output_ptrs,
        input_buses,
        output_buses,
        ui_to_rt: ui_param_rx,
    };
    let controller_half = Vst3Controller {
        core,
        view: std::ptr::null_mut(),
        scale_support: std::ptr::null_mut(),
        plug_frame: std::ptr::null_mut(),
        editor_open: false,
        _audio: None,
        _not_send: PhantomData,
    };
    Ok((audio_half, controller_half))
}

/// SAFETY: initialized component; `(direction, index)` within the bus table.
unsafe fn direction_is_main(component: *mut IComponent, direction: i32, index: i32) -> bool {
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    // SAFETY: live component; writable buffer.
    let answer = unsafe {
        IComponent::get_bus_info(component, MEDIA_TYPE_AUDIO, direction, index, &mut info)
    };
    answer == K_RESULT_OK && info.bus_type == BUS_TYPE_MAIN
}

/// Insert or overwrite a parameter event in `changes` keyed by `ParamID` so
/// each `ParamID` appears in at most one `IParamValueQueue` per process block.
///
/// # Safety
///
/// `changes.queues` must point to an array of at least `changes.capacity` initialized queues.
unsafe fn upsert_param_event(changes: &mut ParamChangesObject, event: PluginParamEvent) -> bool {
    let active = changes.active.max(0) as usize;
    for slot in 0..active {
        // SAFETY: `slot < active <= changes.capacity`.
        let queue = unsafe { &mut *changes.queues.add(slot) };
        if queue.param_id == event.parameter {
            queue.offsets[0] = 0;
            queue.values[0] = event.value;
            queue.point_count = 1;
            return true;
        }
    }
    if active >= changes.capacity {
        return false;
    }
    // SAFETY: `active < changes.capacity`.
    let queue = unsafe { &mut *changes.queues.add(active) };
    queue.param_id = event.parameter;
    queue.offsets[0] = 0;
    queue.values[0] = event.value;
    queue.point_count = 1;
    changes.active = (active + 1) as i32;
    true
}

impl PluginInstance for Vst3Audio {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.core.descriptor
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &self.core.parameters
    }

    fn latency_frames(&self) -> u32 {
        self.core.latency
    }

    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        // Aux input buses are wired by the VST3 multi-bus task; nothing may
        // route into them until that task reads them here.
        debug_assert!(
            audio.aux_inputs.is_empty(),
            "aux inputs are wired by the VST3 multi-bus task"
        );
        let PluginProcessAudio {
            main_inputs: inputs,
            main_outputs: outputs,
            ..
        } = audio;
        debug_assert_eq!(self.input_ptrs.len(), inputs.len());
        debug_assert_eq!(self.output_ptrs.len(), outputs.len());
        for (slot, channel) in self.input_ptrs.iter_mut().zip(inputs) {
            *slot = channel.as_ptr() as *mut f32;
        }
        for (slot, channel) in self.output_ptrs.iter_mut().zip(outputs.iter_mut()) {
            *slot = channel.as_mut_ptr();
        }
        // Fill the parameter-change container field-directly: no FFI round
        // trip, no allocation, and the plugin reads it through the vtable.
        // SAFETY: both boxes are owned by this instance and stay live for
        // the whole process call.
        let changes = unsafe { &mut *self.changes };
        if events.len() > changes.capacity {
            return Err(PluginProcessError::ParameterCapacity {
                received: events.len(),
                capacity: changes.capacity,
            });
        }
        changes.active = 0;
        for &event in events {
            if !(unsafe { upsert_param_event(changes, event) }) {
                return Err(PluginProcessError::ParameterCapacity {
                    received: events.len(),
                    capacity: changes.capacity,
                });
            }
        }
        while (changes.active.max(0) as usize) < changes.capacity {
            let Ok(event) = self.ui_to_rt.pop() else {
                break;
            };
            let _ = unsafe { upsert_param_event(changes, event) };
        }
        // The output container is plugin-written via addParameterData; reset
        // it per block so queues never carry over between process calls.
        // SAFETY: the box is owned by this instance and stays live for the
        // whole process call.
        let out_changes = unsafe { &mut *self.out_changes };
        out_changes.active = 0;

        let mut data = ProcessData {
            process_mode: PROCESS_MODE_REALTIME,
            symbolic_sample_size: SYMBOLIC_SAMPLE_SIZE_32,
            num_samples: outputs.first().map_or(0, |c| c.len()) as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: self.input_buses.as_mut_ptr(),
            outputs: self.output_buses.as_mut_ptr(),
            input_parameter_changes: &mut changes.iface as *mut IParameterChanges,
            output_parameter_changes: &mut out_changes.iface as *mut IParameterChanges,
            input_events: std::ptr::null_mut(),
            output_events: std::ptr::null_mut(),
            process_context: std::ptr::null_mut(),
        };
        // SAFETY: live processor; all buffers and host objects above are
        // valid for the duration of the call.
        let result = unsafe { IAudioProcessor::process(self.core.audio, &mut data) };
        if result != K_RESULT_OK && result != K_RESULT_FALSE {
            return Err(PluginProcessError::Vst3(result));
        }
        Ok(())
    }
}

impl Drop for Vst3Controller {
    fn drop(&mut self) {
        self.close_editor();
    }
}
