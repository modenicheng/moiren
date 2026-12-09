//! VST3 backend: host COM objects, the instantiation lifecycle, and the
//! realtime instance.
//!
//! Host objects (`IHostApplication`, `IComponentHandler`,
//! `IParameterChanges`/`IParamValueQueue`, `IBStream`) are preallocated with
//! the instance and freed with it; their refcounts never trigger deletion.
//! The parameter-change container is written field-directly before each
//! `process` call (no FFI round trip, no allocation); the plugin only reads
//! it through the vtable during the call.

use std::{
    ffi::c_void,
    marker::PhantomData,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use libloading::Library;
use rtrb::{Consumer, Producer, RingBuffer};

pub mod abi;
mod message;

use crate::{
    editor::{
        EditorHostCallbacks, EditorSize, PluginController, RawWindowHandle, SplitPluginInstance,
        SplitPluginPair,
    },
    guard::guarded,
    instance::PluginInstance,
    module::{SharedModule, acquire_module},
    spec::{
        PluginDescriptor, PluginError, PluginFormat, PluginParamEvent, PluginParameterSpec,
        PluginProcessError,
    },
};
use abi::*;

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
// Host COM objects
// ---------------------------------------------------------------------------

/// Refcount plumbing: increments never free here; the instance owns every
/// host object and frees it after the plugin's final release. Plugins must
/// release everything they acquire before terminate returns.
fn bump(refs: &AtomicU32) -> u32 {
    refs.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}
fn drop_ref(refs: &AtomicU32) -> u32 {
    refs.fetch_sub(1, Ordering::Relaxed).max(1)
}

#[repr(C)]
struct HostAppObject {
    iface: IHostApplication,
    refs: AtomicU32,
}

static HOST_APP_VTABLE: IHostApplicationVtable = IHostApplicationVtable {
    query_interface: host_app_query_interface,
    add_ref: host_app_add_ref,
    release: host_app_release,
    get_name: host_app_get_name,
    create_instance: host_app_create_instance,
};

unsafe extern "system" fn host_app_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: `this` is a live HostAppObject per the vtable contract; the
    // IID points at 16 readable bytes.
    if matches!(
        unsafe { *iid.cast::<TUID>() },
        I_HOST_APPLICATION_IID | F_UNKNOWN_IID
    ) {
        // COM rules: a successful queryInterface yields a new reference.
        // SAFETY: pointer identity holds because `iface` is the first field.
        bump(unsafe { &(*(this as *mut HostAppObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
unsafe extern "system" fn host_app_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live HostAppObject.
    bump(unsafe { &(*(this as *mut HostAppObject)).refs })
}
unsafe extern "system" fn host_app_release(this: *mut c_void) -> u32 {
    // SAFETY: live HostAppObject; deletion is the owner's job.
    drop_ref(unsafe { &(*(this as *mut HostAppObject)).refs })
}
unsafe extern "system" fn host_app_get_name(
    _this: *mut IHostApplication,
    name: *mut String128,
) -> i32 {
    if name.is_null() {
        return K_INVALID_ARGUMENT;
    }
    for (offset, unit) in "Moiren".encode_utf16().enumerate() {
        // SAFETY: 128 u16 slots of writable memory; 6 written at most.
        unsafe { *(name as *mut TChar).add(offset) = unit };
    }
    // SAFETY: nul terminator within bounds.
    unsafe { *(name as *mut TChar).add("Moiren".encode_utf16().count()) = 0 };
    K_RESULT_OK
}
unsafe extern "system" fn host_app_create_instance(
    _this: *mut IHostApplication,
    cid: *const u8,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: VST3 supplies a writable output pointer and two readable TUIDs.
    unsafe { *obj = std::ptr::null_mut() };
    if cid.is_null() || iid.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let instance = unsafe { message::new_host_instance(*cid.cast(), *iid.cast()) };
    unsafe { *obj = instance };
    if instance.is_null() {
        K_RESULT_FALSE
    } else {
        K_RESULT_OK
    }
}

#[repr(C)]
struct ComponentHandlerObject {
    iface: IComponentHandler,
    refs: AtomicU32,
    ui_to_rt: Mutex<Producer<PluginParamEvent>>,
    callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
    dirty: AtomicBool,
}

static COMPONENT_HANDLER_VTABLE: IComponentHandlerVtable = IComponentHandlerVtable {
    query_interface: handler_query_interface,
    add_ref: handler_add_ref,
    release: handler_release,
    begin_edit: handler_noop_id,
    perform_edit: handler_perform_edit,
    end_edit: handler_noop_id,
    restart_component: handler_restart_component,
};

unsafe extern "system" fn handler_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: live ComponentHandlerObject; IID readable.
    let requested = unsafe { &*iid.cast::<TUID>() };
    if requested == &I_COMPONENT_HANDLER_IID || requested == &F_UNKNOWN_IID {
        // SAFETY: first-field pointer identity.
        bump(unsafe { &(*(this as *mut ComponentHandlerObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
unsafe extern "system" fn handler_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live object.
    bump(unsafe { &(*(this as *mut ComponentHandlerObject)).refs })
}
unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    // SAFETY: live object; owner-managed lifetime.
    drop_ref(unsafe { &(*(this as *mut ComponentHandlerObject)).refs })
}
unsafe extern "system" fn handler_noop_id(_this: *mut IComponentHandler, _id: u32) -> i32 {
    K_RESULT_OK
}
unsafe extern "system" fn handler_restart_component(
    this: *mut IComponentHandler,
    flags: i32,
) -> i32 {
    if !this.is_null() && flags != 0 {
        // SAFETY: `this` is the first field of ComponentHandlerObject.
        let handler = unsafe { &*(this as *mut ComponentHandlerObject) };
        handler.dirty.store(true, Ordering::Release);
        let cb = handler
            .callbacks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(cb) = cb {
            cb.mark_dirty();
        }
    }
    K_RESULT_OK
}
unsafe extern "system" fn handler_perform_edit(
    this: *mut IComponentHandler,
    id: u32,
    value: ParamValue,
) -> i32 {
    if this.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: `this` is the first field of a live ComponentHandlerObject.
    let handler = unsafe { &*(this as *mut ComponentHandlerObject) };
    if let Ok(mut tx) = handler.ui_to_rt.lock() {
        let _ = tx.push(PluginParamEvent {
            parameter: id,
            value,
        });
    }
    handler.dirty.store(true, Ordering::Release);
    let cb = handler
        .callbacks
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if let Some(cb) = cb {
        cb.mark_dirty();
    }
    K_RESULT_OK
}

#[repr(C)]
struct PlugFrameObject {
    iface: IPlugFrame,
    refs: AtomicU32,
    callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
}

static PLUG_FRAME_VTABLE: IPlugFrameVtable = IPlugFrameVtable {
    query_interface: plug_frame_query_interface,
    add_ref: plug_frame_add_ref,
    release: plug_frame_release,
    resize_view: plug_frame_resize_view,
};

unsafe extern "system" fn plug_frame_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: live PlugFrameObject; IID readable.
    let requested = unsafe { &*iid.cast::<TUID>() };
    if requested == &I_PLUG_FRAME_IID || requested == &F_UNKNOWN_IID {
        // SAFETY: first-field pointer identity.
        bump(unsafe { &(*(this as *mut PlugFrameObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
unsafe extern "system" fn plug_frame_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live object.
    bump(unsafe { &(*(this as *mut PlugFrameObject)).refs })
}
unsafe extern "system" fn plug_frame_release(this: *mut c_void) -> u32 {
    // SAFETY: live object; owner-managed lifetime.
    drop_ref(unsafe { &(*(this as *mut PlugFrameObject)).refs })
}
unsafe extern "system" fn plug_frame_resize_view(
    this: *mut IPlugFrame,
    view: *mut IPlugView,
    new_size: *mut ViewRect,
) -> i32 {
    if this.is_null() || new_size.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: `this` is a live PlugFrameObject and `new_size` is readable.
    let frame = unsafe { &*(this as *mut PlugFrameObject) };
    let mut rect = unsafe { *new_size };
    let target = EditorSize {
        width: rect.width().max(100),
        height: rect.height().max(80),
    };
    let cb = frame
        .callbacks
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if cb.is_some_and(|cb| cb.request_resize(target)) {
        if !view.is_null() {
            // SAFETY: live IPlugView attached to this frame.
            unsafe {
                let _ = IPlugView::on_size(view, &mut rect);
            }
        }
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}

#[repr(C)]
struct QueueObject {
    iface: IParamValueQueue,
    refs: AtomicU32,
    param_id: ParamID,
    offsets: [i32; POINTS_PER_QUEUE],
    values: [f64; POINTS_PER_QUEUE],
    point_count: i32,
}

impl QueueObject {
    fn new() -> Self {
        Self {
            iface: IParamValueQueue {
                vtable: &PARAM_QUEUE_VTABLE,
            },
            refs: AtomicU32::new(1),
            param_id: 0,
            offsets: [0; POINTS_PER_QUEUE],
            values: [0.0; POINTS_PER_QUEUE],
            point_count: 0,
        }
    }
}

#[repr(C)]
struct ParamChangesObject {
    iface: IParameterChanges,
    refs: AtomicU32,
    queues: *mut QueueObject,
    capacity: usize,
    active: i32,
}

static PARAM_CHANGES_VTABLE: IParameterChangesVtable = IParameterChangesVtable {
    query_interface: changes_query_interface,
    add_ref: changes_add_ref,
    release: changes_release,
    get_parameter_count: changes_get_parameter_count,
    get_parameter_data: changes_get_parameter_data,
    add_parameter_data: changes_add_parameter_data,
};

static PARAM_QUEUE_VTABLE: IParamValueQueueVtable = IParamValueQueueVtable {
    query_interface: queue_query_interface,
    add_ref: queue_add_ref,
    release: queue_release,
    get_parameter_id: queue_get_parameter_id,
    get_point_count: queue_get_point_count,
    get_point: queue_get_point,
    add_point: queue_add_point,
};

unsafe extern "system" fn changes_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: live ParamChangesObject; IID readable.
    if unsafe { &*iid.cast::<TUID>() } == &I_PARAM_CHANGES_IID {
        // SAFETY: first-field pointer identity.
        bump(unsafe { &(*(this as *mut ParamChangesObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
unsafe extern "system" fn changes_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live object.
    bump(unsafe { &(*(this as *mut ParamChangesObject)).refs })
}
unsafe extern "system" fn changes_release(this: *mut c_void) -> u32 {
    // SAFETY: live object; owner-managed lifetime.
    drop_ref(unsafe { &(*(this as *mut ParamChangesObject)).refs })
}
unsafe extern "system" fn changes_get_parameter_count(this: *mut IParameterChanges) -> i32 {
    // SAFETY: live object; `active` is fixed before the process call.
    unsafe { (*(this as *mut ParamChangesObject)).active }
}
unsafe extern "system" fn changes_get_parameter_data(
    this: *mut IParameterChanges,
    index: i32,
) -> *mut IParamValueQueue {
    // SAFETY: live object backed by the instance's queue allocation.
    let object = unsafe { &*(this as *mut ParamChangesObject) };
    if index < 0 || index >= object.active {
        return std::ptr::null_mut();
    }
    // SAFETY: index is within the active prefix of the queue array.
    unsafe { &mut (*object.queues.add(index as usize)).iface }
}
unsafe extern "system" fn changes_add_parameter_data(
    this: *mut IParameterChanges,
    id: *const ParamID,
    index: *mut i32,
) -> *mut IParamValueQueue {
    // The host fills queues field-directly before process; this entry point
    // exists for spec completeness and stays allocation-free.
    // SAFETY: live object with the owner's queue allocation.
    let object = unsafe { &mut *(this as *mut ParamChangesObject) };
    if id.is_null() || index.is_null() || object.active as usize >= object.capacity {
        return std::ptr::null_mut();
    }
    // SAFETY: the active count bounds the queue slot.
    let slot = unsafe { &mut *object.queues.add(object.active as usize) };
    slot.param_id = unsafe { *id };
    slot.point_count = 0;
    // SAFETY: out-pointer writable per contract.
    unsafe { *index = object.active };
    object.active += 1;
    &mut slot.iface
}

unsafe extern "system" fn queue_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: live QueueObject; IID readable.
    if unsafe { &*iid.cast::<TUID>() } == &I_PARAM_VALUE_QUEUE_IID {
        // SAFETY: first-field pointer identity.
        bump(unsafe { &(*(this as *mut QueueObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
unsafe extern "system" fn queue_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live object.
    bump(unsafe { &(*(this as *mut QueueObject)).refs })
}
unsafe extern "system" fn queue_release(this: *mut c_void) -> u32 {
    // SAFETY: live object; owner-managed lifetime.
    drop_ref(unsafe { &(*(this as *mut QueueObject)).refs })
}
unsafe extern "system" fn queue_get_parameter_id(this: *mut IParamValueQueue) -> ParamID {
    // SAFETY: live object.
    unsafe { (*(this as *mut QueueObject)).param_id }
}
unsafe extern "system" fn queue_get_point_count(this: *mut IParamValueQueue) -> i32 {
    // SAFETY: live object.
    unsafe { (*(this as *mut QueueObject)).point_count }
}
unsafe extern "system" fn queue_get_point(
    this: *mut IParamValueQueue,
    index: i32,
    sample_offset: *mut i32,
    value: *mut ParamValue,
) -> i32 {
    // SAFETY: live object.
    let queue = unsafe { &*(this as *mut QueueObject) };
    if index < 0 || index >= queue.point_count {
        return K_INVALID_ARGUMENT;
    }
    if !sample_offset.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *sample_offset = queue.offsets[index as usize] };
    }
    if !value.is_null() {
        // SAFETY: as above.
        unsafe { *value = queue.values[index as usize] };
    }
    K_RESULT_OK
}
unsafe extern "system" fn queue_add_point(
    this: *mut IParamValueQueue,
    sample_offset: i32,
    value: ParamValue,
    index: *mut i32,
) -> i32 {
    // SAFETY: live object.
    let queue = unsafe { &mut *(this as *mut QueueObject) };
    if queue.point_count as usize >= POINTS_PER_QUEUE {
        return K_RESULT_FALSE;
    }
    let slot = queue.point_count as usize;
    queue.offsets[slot] = sample_offset;
    queue.values[slot] = value;
    if !index.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *index = slot as i32 };
    }
    queue.point_count += 1;
    K_RESULT_OK
}

/// Control-side byte stream: a growable sink for `getState`, a shrinking
/// source for `setState`. Stack-allocated for the duration of one transfer.
/// Serves both `IBStream` (first field) and `ISizeableStream` (second
/// field) from one object, like a C++ class inheriting both.
#[repr(C)]
struct BStreamObject<'a> {
    iface: IBStream,
    sizeable: ISizeableStream,
    refs: AtomicU32,
    target: StreamTarget<'a>,
}

enum StreamTarget<'a> {
    Write(&'a mut Vec<u8>),
    Read { consumed: usize, source: &'a [u8] },
}

/// Seek modes from `IBStream::IStreamSeekMode`.
const IB_SEEK_SET: i32 = 0;
const IB_SEEK_CUR: i32 = 1;
const IB_SEEK_END: i32 = 2;

static B_STREAM_VTABLE: IBStreamVtable = IBStreamVtable {
    query_interface: bstream_query_interface,
    add_ref: bstream_add_ref,
    release: bstream_release,
    read: bstream_read,
    write: bstream_write,
    seek: bstream_seek,
    tell: bstream_tell,
};

static SIZEABLE_STREAM_VTABLE: ISizeableStreamVtable = ISizeableStreamVtable {
    query_interface: sizeable_query_interface,
    add_ref: bstream_add_ref,
    release: bstream_release,
    get_stream_size: sizeable_get_stream_size,
    set_stream_size: sizeable_set_stream_size,
};

unsafe extern "system" fn bstream_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: live BStreamObject; IID readable.
    if unsafe { &*iid.cast::<TUID>() } == &I_B_STREAM_IID {
        // SAFETY: first-field pointer identity.
        bump(unsafe { &(*(this as *mut BStreamObject)).refs });
        unsafe { *obj = this };
        K_RESULT_OK
    } else if unsafe { &*iid.cast::<TUID>() } == &I_SIZEABLE_STREAM_IID {
        // SAFETY: the sizeable field is at a fixed offset; both interface
        // pointers recover the same object.
        let object = unsafe { &mut *(this as *mut BStreamObject) };
        bump(&object.refs);
        unsafe { *obj = &mut object.sizeable as *mut ISizeableStream as *mut c_void };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}
/// QI entry of the sizeable interface; same object, offset-adjusted `this`.
unsafe extern "system" fn sizeable_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    // SAFETY: the sizeable pointer is at a fixed offset inside BStreamObject.
    let base = (this as *mut u8)
        .wrapping_sub(std::mem::offset_of!(BStreamObject, sizeable))
        .cast::<BStreamObject>();
    // SAFETY: base is the object's first interface, whose QI covers all IIDs.
    unsafe { bstream_query_interface(base.cast(), iid, obj) }
}
unsafe extern "system" fn bstream_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: live object.
    bump(unsafe { &(*(this as *mut BStreamObject)).refs })
}
unsafe extern "system" fn bstream_release(this: *mut c_void) -> u32 {
    // SAFETY: live object; stack-allocated by the state transfer.
    drop_ref(unsafe { &(*(this as *mut BStreamObject)).refs })
}
unsafe extern "system" fn bstream_read(
    this: *mut IBStream,
    buffer: *mut c_void,
    num_bytes: i32,
    num_bytes_read: *mut i32,
) -> i32 {
    // SAFETY: live object; the enum tag selects the read side.
    let object = unsafe { &mut *(this as *mut BStreamObject) };
    let StreamTarget::Read { consumed, source } = &mut object.target else {
        return K_NOT_IMPLEMENTED;
    };
    let take = (num_bytes.max(0) as usize).min(source.len() - *consumed);
    if take > 0 && !buffer.is_null() {
        // SAFETY: plugin-owned destination with num_bytes capacity.
        unsafe {
            std::ptr::copy_nonoverlapping(
                source.as_ptr().add(*consumed),
                buffer.cast::<u8>(),
                take,
            );
        };
    }
    *consumed += take;
    if !num_bytes_read.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *num_bytes_read = take as i32 };
    }
    K_RESULT_OK
}
unsafe extern "system" fn bstream_write(
    this: *mut IBStream,
    buffer: *mut c_void,
    num_bytes: i32,
    num_bytes_written: *mut i32,
) -> i32 {
    // SAFETY: live object; the enum tag selects the write side.
    let object = unsafe { &mut *(this as *mut BStreamObject) };
    let StreamTarget::Write(sink) = &mut object.target else {
        return K_NOT_IMPLEMENTED;
    };
    let bytes: &[u8] = if buffer.is_null() || num_bytes <= 0 {
        &[]
    } else {
        // SAFETY: num_bytes of readable plugin memory per the contract.
        unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), num_bytes as usize) }
    };
    sink.extend_from_slice(bytes);
    if !num_bytes_written.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *num_bytes_written = bytes.len() as i32 };
    }
    K_RESULT_OK
}
/// Seek. `kResultTrue` equals `kResultOk` (0) in the official enum, so
/// successful seeks answer `K_RESULT_OK`: JUCE's setState bails out through
/// its seek-to-beginning guard unless the seek reports exactly that.
unsafe extern "system" fn bstream_seek(
    this: *mut IBStream,
    pos: i64,
    mode: i32,
    result: *mut i64,
) -> i32 {
    // SAFETY: live object.
    let object = unsafe { &mut *(this as *mut BStreamObject) };
    let outcome = match &mut object.target {
        StreamTarget::Read { consumed, source } => {
            let length = source.len() as i64;
            let target = match mode {
                IB_SEEK_SET => Some(pos),
                IB_SEEK_CUR => i64::try_from(*consumed)
                    .ok()
                    .and_then(|c| c.checked_add(pos)),
                IB_SEEK_END => length.checked_add(pos),
                _ => None,
            };
            let Some(target) = target else {
                return K_INVALID_ARGUMENT;
            };
            if target < 0 || target > length {
                return K_INVALID_ARGUMENT;
            }
            *consumed = target as usize;
            target
        }
        StreamTarget::Write(sink) => {
            if mode != IB_SEEK_SET {
                return K_NOT_IMPLEMENTED;
            }
            let target = pos.clamp(0, i64::try_from(sink.len()).unwrap_or(i64::MAX));
            sink.truncate(target as usize);
            target
        }
    };
    if !result.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *result = outcome };
    }
    K_RESULT_OK
}
unsafe extern "system" fn bstream_tell(this: *mut IBStream, pos: *mut i64) -> i32 {
    // SAFETY: live object.
    let object = unsafe { &*(this as *mut BStreamObject) };
    let position = match &object.target {
        StreamTarget::Read { consumed, .. } => *consumed as i64,
        StreamTarget::Write(sink) => sink.len() as i64,
    };
    if !pos.is_null() {
        // SAFETY: out-pointer writable per contract.
        unsafe { *pos = position };
    }
    K_RESULT_OK
}
/// JUCE's setState prefers a sized read (readFromMemoryStream) when the
/// stream offers ISizeableStream; serving the size spares every client the
/// probe-and-collect fallback.
unsafe extern "system" fn sizeable_get_stream_size(
    this: *mut ISizeableStream,
    size: *mut i64,
) -> i32 {
    // SAFETY: the sizeable pointer is at a fixed offset inside BStreamObject.
    let object = unsafe {
        &*((this as *mut u8)
            .wrapping_sub(std::mem::offset_of!(BStreamObject, sizeable))
            .cast::<BStreamObject>())
    };
    let length = match &object.target {
        StreamTarget::Read { source, .. } => source.len() as i64,
        StreamTarget::Write(sink) => sink.len() as i64,
    };
    if size.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: out-pointer writable per contract.
    unsafe { *size = length };
    K_RESULT_OK
}
unsafe extern "system" fn sizeable_set_stream_size(_this: *mut ISizeableStream, _size: i64) -> i32 {
    K_NOT_IMPLEMENTED
}

impl<'a> BStreamObject<'a> {
    fn writer(sink: &'a mut Vec<u8>) -> Self {
        Self {
            iface: IBStream {
                vtable: &B_STREAM_VTABLE,
            },
            sizeable: ISizeableStream {
                vtable: &SIZEABLE_STREAM_VTABLE,
            },
            refs: AtomicU32::new(1),
            target: StreamTarget::Write(sink),
        }
    }

    fn reader(source: &'a [u8]) -> Self {
        Self {
            iface: IBStream {
                vtable: &B_STREAM_VTABLE,
            },
            sizeable: ISizeableStream {
                vtable: &SIZEABLE_STREAM_VTABLE,
            },
            refs: AtomicU32::new(1),
            target: StreamTarget::Read {
                consumed: 0,
                source,
            },
        }
    }

    fn stream_mut(&mut self) -> *mut IBStream {
        &mut self.iface
    }
}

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
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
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
        });
    }
    // SAFETY: the factory2 pointer, when non-null, holds one reference.
    if !factory2.is_null() {
        unsafe { IPluginFactory2::release(factory2) };
    }
    Ok(descriptors)
}
