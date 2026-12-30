//! Host-side VST3 COM objects, split out of [`super`]: the host
//! application, the component handler, the plug frame, the parameter-change
//! containers, and the control-side state stream.
//!
//! Every object is `#[repr(C)]` with its interface as the first field and is
//! preallocated with the instance (or the editor, for `PlugFrameObject`) and
//! freed by its owner; refcounts never trigger deletion here (every object
//! sets `SELF_FREEING = false`). The `IUnknown` vtable slots come from the
//! shared generic backend in [`super::message`]; only interface-specific
//! slots are defined here. Increments and decrements are atomic, relaxed;
//! the plugin may touch these objects from its own threads during a call,
//! so the refcells must not free or reallocate.

use std::{
    ffi::c_void,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use rtrb::Producer;

use super::POINTS_PER_QUEUE;
use super::abi::*;
use super::message::{self, HostInterface, add_ref, query, release};
use crate::{
    editor::{EditorHostCallbacks, EditorSize},
    spec::PluginParamEvent,
};

// ---------------------------------------------------------------------------
// Host COM objects
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct HostAppObject {
    pub(super) iface: IHostApplication,
    pub(super) refs: AtomicU32,
}

impl HostInterface for HostAppObject {
    const IID: TUID = I_HOST_APPLICATION_IID;
    /// Instance-owned: freed by the instance after the plugin's final
    /// release, never through the refcount.
    const SELF_FREEING: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

pub(super) static HOST_APP_VTABLE: IHostApplicationVtable = IHostApplicationVtable {
    query_interface: query::<HostAppObject>,
    add_ref: add_ref::<HostAppObject>,
    release: release::<HostAppObject>,
    get_name: host_app_get_name,
    create_instance: host_app_create_instance,
};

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
pub(super) struct ComponentHandlerObject {
    pub(super) iface: IComponentHandler,
    pub(super) refs: AtomicU32,
    pub(super) ui_to_rt: Mutex<Producer<PluginParamEvent>>,
    pub(super) callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
    pub(super) dirty: AtomicBool,
}

impl HostInterface for ComponentHandlerObject {
    const IID: TUID = I_COMPONENT_HANDLER_IID;
    /// Instance-owned.
    const SELF_FREEING: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

pub(super) static COMPONENT_HANDLER_VTABLE: IComponentHandlerVtable = IComponentHandlerVtable {
    query_interface: query::<ComponentHandlerObject>,
    add_ref: add_ref::<ComponentHandlerObject>,
    release: release::<ComponentHandlerObject>,
    begin_edit: handler_noop_id,
    perform_edit: handler_perform_edit,
    end_edit: handler_noop_id,
    restart_component: handler_restart_component,
};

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
        // Host callbacks can be reached from a misbehaving plugin's audio
        // thread, so this must never block: on lock contention we skip the
        // callback; the dirty flag above is an independent, already-set atomic.
        handler.dirty.store(true, Ordering::Release);
        let cb = match handler.callbacks.try_lock() {
            Ok(guard) => guard.clone(),
            Err(TryLockError::Poisoned(err)) => err.into_inner().clone(),
            Err(TryLockError::WouldBlock) => None,
        };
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
    // Like `restart_component`, this host callback may be reached from a
    // misbehaving plugin's audio thread, so nothing here may block: on
    // contention we drop the regenerable event or callback, never wait.
    if let Ok(mut tx) = handler.ui_to_rt.try_lock() {
        let _ = tx.push(PluginParamEvent {
            parameter: id,
            value,
        });
    }
    handler.dirty.store(true, Ordering::Release);
    let cb = match handler.callbacks.try_lock() {
        Ok(guard) => guard.clone(),
        Err(TryLockError::Poisoned(err)) => err.into_inner().clone(),
        Err(TryLockError::WouldBlock) => None,
    };
    if let Some(cb) = cb {
        cb.mark_dirty();
    }
    K_RESULT_OK
}

#[repr(C)]
pub(super) struct PlugFrameObject {
    pub(super) iface: IPlugFrame,
    pub(super) refs: AtomicU32,
    pub(super) callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
}

impl HostInterface for PlugFrameObject {
    const IID: TUID = I_PLUG_FRAME_IID;
    /// Editor-owned: freed by `close_editor` after the view is detached.
    const SELF_FREEING: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

pub(super) static PLUG_FRAME_VTABLE: IPlugFrameVtable = IPlugFrameVtable {
    query_interface: query::<PlugFrameObject>,
    add_ref: add_ref::<PlugFrameObject>,
    release: release::<PlugFrameObject>,
    resize_view: plug_frame_resize_view,
};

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
pub(super) struct QueueObject {
    pub(super) iface: IParamValueQueue,
    pub(super) refs: AtomicU32,
    pub(super) param_id: ParamID,
    pub(super) offsets: [i32; POINTS_PER_QUEUE],
    pub(super) values: [f64; POINTS_PER_QUEUE],
    pub(super) point_count: i32,
}

impl HostInterface for QueueObject {
    const IID: TUID = I_PARAM_VALUE_QUEUE_IID;
    /// Instance-owned.
    const SELF_FREEING: bool = false;
    /// The queue answers only its own IID, not `FUnknown` — the historical
    /// contract of this container.
    const ANSWERS_IUNKNOWN: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

impl QueueObject {
    pub(super) fn new() -> Self {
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
pub(super) struct ParamChangesObject {
    pub(super) iface: IParameterChanges,
    pub(super) refs: AtomicU32,
    pub(super) queues: *mut QueueObject,
    pub(super) capacity: usize,
    pub(super) active: i32,
}

impl HostInterface for ParamChangesObject {
    const IID: TUID = I_PARAM_CHANGES_IID;
    /// Instance-owned.
    const SELF_FREEING: bool = false;
    /// The container answers only its own IID, not `FUnknown` — the
    /// historical contract of this container.
    const ANSWERS_IUNKNOWN: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

pub(super) static PARAM_CHANGES_VTABLE: IParameterChangesVtable = IParameterChangesVtable {
    query_interface: query::<ParamChangesObject>,
    add_ref: add_ref::<ParamChangesObject>,
    release: release::<ParamChangesObject>,
    get_parameter_count: changes_get_parameter_count,
    get_parameter_data: changes_get_parameter_data,
    add_parameter_data: changes_add_parameter_data,
};

static PARAM_QUEUE_VTABLE: IParamValueQueueVtable = IParamValueQueueVtable {
    query_interface: query::<QueueObject>,
    add_ref: add_ref::<QueueObject>,
    release: release::<QueueObject>,
    get_parameter_id: queue_get_parameter_id,
    get_point_count: queue_get_point_count,
    get_point: queue_get_point,
    add_point: queue_add_point,
};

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
pub(super) struct BStreamObject<'a> {
    pub(super) iface: IBStream,
    pub(super) sizeable: ISizeableStream,
    pub(super) refs: AtomicU32,
    target: StreamTarget<'a>,
}

impl HostInterface for BStreamObject<'_> {
    const IID: TUID = I_B_STREAM_IID;
    /// Stack-allocated per state transfer; never freed through release.
    const SELF_FREEING: bool = false;
    /// `query_interface` is object-specific (the dual-interface offset
    /// branch below), so this const is not consulted.
    const ANSWERS_IUNKNOWN: bool = false;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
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
    add_ref: add_ref::<BStreamObject>,
    release: release::<BStreamObject>,
    read: bstream_read,
    write: bstream_write,
    seek: bstream_seek,
    tell: bstream_tell,
};

static SIZEABLE_STREAM_VTABLE: ISizeableStreamVtable = ISizeableStreamVtable {
    query_interface: sizeable_query_interface,
    add_ref: sizeable_add_ref,
    release: sizeable_release,
    get_stream_size: sizeable_get_stream_size,
    set_stream_size: sizeable_set_stream_size,
};

/// Object-specific QI: one object serves two interfaces, and the sizeable
/// request must answer with the offset-adjusted interface pointer.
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
        unsafe { add_ref::<BStreamObject>(this) };
        unsafe { *obj = this };
        K_RESULT_OK
    } else if unsafe { &*iid.cast::<TUID>() } == &I_SIZEABLE_STREAM_IID {
        // SAFETY: the sizeable field is at a fixed offset; both interface
        // pointers recover the same object. The refcount bump runs on the
        // bare `this` before the mutable reborrow below.
        unsafe { add_ref::<BStreamObject>(this) };
        let object = unsafe { &mut *(this as *mut BStreamObject) };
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
/// `addRef` on the secondary `ISizeableStream` interface; recovers the base
/// `BStreamObject` before touching `refs` so `this + offset_of!(refs)` does
/// not alias into `BStreamObject::target`.
unsafe extern "system" fn sizeable_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: the sizeable pointer is at a fixed offset inside BStreamObject.
    let base = (this as *mut u8)
        .wrapping_sub(std::mem::offset_of!(BStreamObject, sizeable))
        .cast::<c_void>();
    // SAFETY: `base` points to the live `BStreamObject` whose first field is `IBStream`.
    unsafe { add_ref::<BStreamObject>(base) }
}
/// `release` on the secondary `ISizeableStream` interface; same base adjustment
/// as [`sizeable_add_ref`].
unsafe extern "system" fn sizeable_release(this: *mut c_void) -> u32 {
    // SAFETY: the sizeable pointer is at a fixed offset inside BStreamObject.
    let base = (this as *mut u8)
        .wrapping_sub(std::mem::offset_of!(BStreamObject, sizeable))
        .cast::<c_void>();
    // SAFETY: `base` points to the live `BStreamObject` whose first field is `IBStream`.
    unsafe { release::<BStreamObject>(base) }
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
    pub(super) fn writer(sink: &'a mut Vec<u8>) -> Self {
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

    pub(super) fn reader(source: &'a [u8]) -> Self {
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

    pub(super) fn stream_mut(&mut self) -> *mut IBStream {
        &mut self.iface
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizeable_stream_add_ref_and_release_preserve_reader_target() {
        let payload = b"moiren-vst3-state-payload";
        let mut stream = BStreamObject::reader(payload);
        let mut raw: *mut c_void = std::ptr::null_mut();

        // SAFETY: `stream` is live for the entire test; `raw` is writable.
        let qi = unsafe {
            bstream_query_interface(
                stream.stream_mut().cast(),
                I_SIZEABLE_STREAM_IID.as_ptr(),
                &mut raw,
            )
        };
        assert_eq!(qi, K_RESULT_OK);
        assert!(!raw.is_null());
        assert_ne!(raw, stream.stream_mut().cast());
        assert_eq!(stream.refs.load(Ordering::Relaxed), 2);

        let sizeable = raw.cast::<ISizeableStream>();
        let mut size: i64 = -1;
        // SAFETY: `sizeable` points to `stream.sizeable`, initialized with `SIZEABLE_STREAM_VTABLE`.
        unsafe {
            let vtable = &*(*sizeable).vtable;
            assert_eq!((vtable.get_stream_size)(sizeable, &mut size), K_RESULT_OK);
            assert_eq!(size, payload.len() as i64);
            assert_eq!((vtable.add_ref)(raw), 3);
            assert_eq!(stream.refs.load(Ordering::Relaxed), 3);
            assert_eq!((vtable.release)(raw), 3);
            assert_eq!((vtable.release)(raw), 2);
        }
        assert_eq!(stream.refs.load(Ordering::Relaxed), 1);

        let mut buf = vec![0u8; payload.len()];
        let mut num_read: i32 = 0;
        // SAFETY: `stream` is live and `buf` has `payload.len()` writable bytes.
        let read_rc = unsafe {
            bstream_read(
                stream.stream_mut(),
                buf.as_mut_ptr().cast(),
                buf.len() as i32,
                &mut num_read,
            )
        };
        assert_eq!(read_rc, K_RESULT_OK);
        assert_eq!(num_read, payload.len() as i32);
        assert_eq!(buf.as_slice(), payload);
    }

    #[test]
    fn sizeable_stream_add_ref_and_release_preserve_writer_target() {
        let payload = b"moiren-vst3-writer-payload";
        let mut sink = Vec::new();
        let mut stream = BStreamObject::writer(&mut sink);
        let mut raw: *mut c_void = std::ptr::null_mut();

        // SAFETY: `stream` is live for the entire test; `raw` is writable.
        let qi = unsafe {
            bstream_query_interface(
                stream.stream_mut().cast(),
                I_SIZEABLE_STREAM_IID.as_ptr(),
                &mut raw,
            )
        };
        assert_eq!(qi, K_RESULT_OK);
        assert!(!raw.is_null());
        assert_eq!(stream.refs.load(Ordering::Relaxed), 2);

        let sizeable = raw.cast::<ISizeableStream>();
        // SAFETY: `sizeable` points to `stream.sizeable`, initialized with `SIZEABLE_STREAM_VTABLE`.
        unsafe {
            let vtable = &*(*sizeable).vtable;
            assert_eq!((vtable.add_ref)(raw), 3);
            assert_eq!(stream.refs.load(Ordering::Relaxed), 3);
            assert_eq!((vtable.release)(raw), 3);
            assert_eq!((vtable.release)(raw), 2);
        }
        assert_eq!(stream.refs.load(Ordering::Relaxed), 1);

        let mut written: i32 = 0;
        // SAFETY: `stream` is live and `payload` is readable.
        let write_rc = unsafe {
            bstream_write(
                stream.stream_mut(),
                payload.as_ptr().cast_mut().cast(),
                payload.len() as i32,
                &mut written,
            )
        };
        assert_eq!(write_rc, K_RESULT_OK);
        assert_eq!(written, payload.len() as i32);

        let mut size: i64 = -1;
        // SAFETY: `sizeable` points to `stream.sizeable` and `size` is writable.
        unsafe {
            let vtable = &*(*sizeable).vtable;
            assert_eq!((vtable.get_stream_size)(sizeable, &mut size), K_RESULT_OK);
        }
        assert_eq!(size, payload.len() as i64);
        assert_eq!(sink.as_slice(), payload);
    }
}
