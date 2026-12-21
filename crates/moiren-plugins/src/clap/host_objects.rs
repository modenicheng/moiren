//! CLAP host callback objects and per-thread state, split out of [`super`].
//!
//! The host state, timers, preallocated event queues, and callback thunks
//! live here; the instance owns the boxes and drives their lifecycle.

use std::{
    ffi::{CStr, c_char},
    os::raw::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rtrb::Producer;

use super::abi::*;
use crate::{
    editor::{EditorHostCallbacks, EditorSize},
    spec::PluginParamEvent,
};

static NEXT_THREAD_TAG: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static THREAD_TAG: u64 = NEXT_THREAD_TAG.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn current_thread_tag() -> u64 {
    THREAD_TAG.with(|tag| *tag)
}

pub(super) struct TimerEntry {
    pub(super) id: u32,
    pub(super) period: Duration,
    pub(super) next_fire: Instant,
}

#[derive(Default)]
pub(super) struct TimerRegistry {
    next_id: u32,
    pub(super) entries: Vec<TimerEntry>,
}

pub(super) struct ClapHostState {
    pub(super) main_thread_tag: AtomicU64,
    pub(super) audio_thread_tag: AtomicU64,
    pub(super) processing_started: AtomicBool,
    pub(super) callback_requested: AtomicBool,
    pub(super) flush_requested: AtomicBool,
    pub(super) timers: Mutex<TimerRegistry>,
    pub(super) callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
}

impl ClapHostState {
    fn from_host<'a>(host: *const ClapHost) -> Option<&'a Self> {
        if host.is_null() {
            return None;
        }
        // SAFETY: `host_data` points at a `Box<ClapHostState>` kept alive by
        // `ClapCore` until after `ClapPlugin::destroy`.
        let ptr = unsafe { (*host).host_data } as *const Self;
        (!ptr.is_null()).then(|| unsafe { &*ptr })
    }
}

unsafe extern "C" fn thread_check_is_main(host: *const ClapHost) -> bool {
    ClapHostState::from_host(host)
        .is_some_and(|s| s.main_thread_tag.load(Ordering::Relaxed) == current_thread_tag())
}

unsafe extern "C" fn thread_check_is_audio(host: *const ClapHost) -> bool {
    ClapHostState::from_host(host).is_some_and(|s| {
        let tag = s.audio_thread_tag.load(Ordering::Relaxed);
        tag != 0 && tag == current_thread_tag()
    })
}

static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck {
    is_main_thread: thread_check_is_main,
    is_audio_thread: thread_check_is_audio,
};

unsafe extern "C" fn gui_resize_hints_changed(_host: *const ClapHost) {}

unsafe extern "C" fn gui_request_resize(host: *const ClapHost, width: u32, height: u32) -> bool {
    let Some(state) = ClapHostState::from_host(host) else {
        return false;
    };
    let cb = state
        .callbacks
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    cb.is_some_and(|cb| cb.request_resize(EditorSize { width, height }))
}

unsafe extern "C" fn gui_request_show(_host: *const ClapHost) -> bool {
    true
}

unsafe extern "C" fn gui_request_hide(_host: *const ClapHost) -> bool {
    false
}

unsafe extern "C" fn gui_closed(_host: *const ClapHost, _was_destroyed: bool) {}

static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: gui_resize_hints_changed,
    request_resize: gui_request_resize,
    request_show: gui_request_show,
    request_hide: gui_request_hide,
    closed: gui_closed,
};

unsafe extern "C" fn timer_register(
    host: *const ClapHost,
    period_ms: u32,
    timer_id: *mut u32,
) -> bool {
    let (Some(state), false) = (ClapHostState::from_host(host), timer_id.is_null()) else {
        return false;
    };
    let mut timers = state.timers.lock().unwrap_or_else(|p| p.into_inner());
    timers.next_id = timers.next_id.wrapping_add(1).max(1);
    let id = timers.next_id;
    let period = Duration::from_millis(u64::from(period_ms.max(5)));
    timers.entries.push(TimerEntry {
        id,
        period,
        next_fire: Instant::now() + period,
    });
    // SAFETY: out pointer checked non-null above.
    unsafe { *timer_id = id };
    true
}

unsafe extern "C" fn timer_unregister(host: *const ClapHost, timer_id: u32) -> bool {
    let Some(state) = ClapHostState::from_host(host) else {
        return false;
    };
    let mut timers = state.timers.lock().unwrap_or_else(|p| p.into_inner());
    let before = timers.entries.len();
    timers.entries.retain(|entry| entry.id != timer_id);
    timers.entries.len() != before
}

static HOST_TIMER_SUPPORT: ClapHostTimerSupport = ClapHostTimerSupport {
    register_timer: timer_register,
    unregister_timer: timer_unregister,
};

unsafe extern "C" fn params_rescan(_host: *const ClapHost, _flags: u32) {}
unsafe extern "C" fn params_clear(_host: *const ClapHost, _param_id: u32, _flags: u32) {}
unsafe extern "C" fn params_request_flush(host: *const ClapHost) {
    if let Some(state) = ClapHostState::from_host(host) {
        state.flush_requested.store(true, Ordering::Release);
    }
}

static HOST_PARAMS: ClapHostParams = ClapHostParams {
    rescan: params_rescan,
    clear: params_clear,
    request_flush: params_request_flush,
};

unsafe extern "C" fn host_get_extension(
    _host: *const ClapHost,
    extension_id: *const c_char,
) -> *const c_void {
    if extension_id.is_null() {
        return std::ptr::null();
    }
    // SAFETY: extension_id is a nul-terminated extension string per CLAP spec.
    let bytes = unsafe { CStr::from_ptr(extension_id) }.to_bytes_with_nul();
    if bytes == CLAP_EXT_THREAD_CHECK {
        (&HOST_THREAD_CHECK as *const ClapHostThreadCheck).cast()
    } else if bytes == CLAP_EXT_GUI {
        (&HOST_GUI as *const ClapHostGui).cast()
    } else if bytes == CLAP_EXT_TIMER_SUPPORT {
        (&HOST_TIMER_SUPPORT as *const ClapHostTimerSupport).cast()
    } else if bytes == CLAP_EXT_PARAMS {
        (&HOST_PARAMS as *const ClapHostParams).cast()
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn host_request_restart(_host: *const ClapHost) {}
unsafe extern "C" fn host_request_process(_host: *const ClapHost) {}
unsafe extern "C" fn host_request_callback(host: *const ClapHost) {
    // RT-safe: sets a single atomic flag without allocating, locking, or syscalls.
    if let Some(state) = ClapHostState::from_host(host) {
        state.callback_requested.store(true, Ordering::Release);
    }
}

pub(super) fn host_boxed(host_state: *mut ClapHostState) -> Box<ClapHost> {
    Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: host_state.cast(),
        name: c"Moiren".as_ptr(),
        vendor: c"Moiren".as_ptr(),
        url: c"".as_ptr(),
        version: c"0.1".as_ptr(),
        get_extension: host_get_extension,
        request_restart: host_request_restart,
        request_process: host_request_process,
        request_callback: host_request_callback,
    })
}

/// Preallocated event list handed to the plugin inside `clap_process`.
pub(super) struct EventQueue {
    pub(super) list: ClapInputEvents,
    pub(super) events: Box<[ClapEventParamValue]>,
    pub(super) len: u32,
}

pub(super) unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    let queue = unsafe { (*list).ctx as *const EventQueue };
    if queue.is_null() {
        return 0;
    }
    // SAFETY: ctx points at the EventQueue owning this list (set at
    // construction, before any plugin call).
    unsafe { (*queue).len }
}
pub(super) unsafe extern "C" fn events_get(
    list: *const ClapInputEvents,
    index: u32,
) -> *const ClapEventHeader {
    let queue = unsafe { (*list).ctx as *const EventQueue };
    if queue.is_null() || index >= unsafe { (*queue).len } {
        return std::ptr::null();
    }
    // SAFETY: index is bounds-checked against len, which only shrinks to the
    // events capacity fixed at construction.
    unsafe { (*queue).events.as_ptr().add(index as usize).cast() }
}

/// Preallocated RT->UI output-event sink (lockless `rtrb` + atomic dirty flag).
pub(super) struct OutEventQueue {
    pub(super) list: ClapOutputEvents,
    pub(super) tx: Producer<PluginParamEvent>,
    pub(super) dirty: Arc<AtomicBool>,
}

pub(super) unsafe extern "C" fn out_events_try_push(
    list: *const ClapOutputEvents,
    event: *const ClapEventHeader,
) -> bool {
    let queue = unsafe { (*list).ctx as *mut OutEventQueue };
    if queue.is_null() || event.is_null() {
        return false;
    }
    // SAFETY: valid header pointer during process() or flush().
    let header = unsafe { &*event };
    if header.space_id == CLAP_CORE_EVENT_SPACE_ID
        && header.event_type == CLAP_EVENT_PARAM_VALUE
        && header.size as usize >= std::mem::size_of::<ClapEventParamValue>()
    {
        // SAFETY: header size confirms ClapEventParamValue payload.
        let param = unsafe { &*(event.cast::<ClapEventParamValue>()) };
        let queue_ref = unsafe { &mut *queue };
        let _ = queue_ref.tx.push(PluginParamEvent {
            parameter: param.param_id,
            value: param.value,
        });
        queue_ref.dirty.store(true, Ordering::Release);
    }
    true
}

pub(super) unsafe extern "C" fn noop_out_events_try_push(
    _list: *const ClapOutputEvents,
    _event: *const ClapEventHeader,
) -> bool {
    true
}

pub(super) unsafe extern "C" fn empty_events_size(_list: *const ClapInputEvents) -> u32 {
    0
}
pub(super) unsafe extern "C" fn empty_events_get(
    _list: *const ClapInputEvents,
    _index: u32,
) -> *const ClapEventHeader {
    std::ptr::null()
}

pub(super) unsafe extern "C" fn ostream_write(
    stream: *const ClapOstream,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    let sink = unsafe { (*stream).ctx as *mut Vec<u8> };
    if sink.is_null() || buffer.is_null() || size > isize::MAX as u64 {
        return -1;
    }
    // SAFETY: the plugin owns `buffer` for the duration of the call; the Vec
    // belongs to save_state's frame.
    let bytes = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize) };
    unsafe { (*sink).extend_from_slice(bytes) };
    size as i64
}

pub(super) unsafe extern "C" fn istream_read(
    stream: *const ClapIstream,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
    let remaining = unsafe { (*stream).ctx as *mut &[u8] };
    if remaining.is_null() || buffer.is_null() {
        return -1;
    }
    // SAFETY: the source slice belongs to load_state's frame and is only
    // advanced here; the destination is plugin-owned memory with at least
    // `size` valid bytes per the stream contract.
    unsafe {
        let source: &[u8] = &*remaining;
        let take = (size as usize).min(source.len());
        if take > 0 {
            std::ptr::copy_nonoverlapping(source.as_ptr(), buffer.cast::<u8>(), take);
            *remaining = &source[take..];
        }
        take as i64
    }
}
