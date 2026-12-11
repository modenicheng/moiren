//! CLAP backend: library entry, host callbacks, and the live instance.
//!
//! The host advertises no extensions (`get_extension` returns null) and the
//! request callbacks are accepted-and-ignored sinks: restart handling is a
//! documented follow-up, not part of the MVP. All FFI happens control-side
//! except `process`, whose plumbing is fully preallocated.

use std::{
    ffi::{CStr, CString, c_char},
    marker::PhantomData,
    os::raw::c_void,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use libloading::Library;
use rtrb::{Consumer, Producer, RingBuffer};

pub mod abi;
pub mod ports;

use crate::{
    editor::{
        EditorHostCallbacks, EditorSize, PluginController, RawWindowHandle, SplitPluginInstance,
        SplitPluginPair,
    },
    guard::guarded,
    instance::{PluginInstance, PluginProcessAudio},
    module::{SharedModule, acquire_module},
    spec::{
        PluginBusLayout, PluginDescriptor, PluginError, PluginFormat, PluginParamEvent,
        PluginParameterSpec, PluginProcessError,
    },
};
use abi::*;

static NEXT_THREAD_TAG: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static THREAD_TAG: u64 = NEXT_THREAD_TAG.fetch_add(1, Ordering::Relaxed);
}

fn current_thread_tag() -> u64 {
    THREAD_TAG.with(|tag| *tag)
}

const CLAP_ENTRY_SYMBOL: &[u8] = b"clap_entry";

/// Module-level state shared by every instance of one CLAP file.
struct ClapModule {
    _module: Arc<SharedModule>,
    entry: &'static ClapEntry,
}

fn load_module(path: &Path) -> Result<ClapModule, PluginError> {
    let module = acquire_module(path, |library| {
        // SAFETY: the entry reference is used within this callback, while
        // the library handle passed in is live.
        let entry: &'static ClapEntry = unsafe { entry_of(library)? };
        if entry.clap_version.major != 1 {
            return Err(PluginError::Entry(format!(
                "unsupported CLAP version {}.{}.{}",
                entry.clap_version.major, entry.clap_version.minor, entry.clap_version.revision
            )));
        }
        let path_bytes = CString::new(path.as_os_str().to_string_lossy().as_bytes())
            .map_err(|_| PluginError::Entry("plugin path is not a valid C string".into()))?;
        if !(unsafe { (entry.init)(path_bytes.as_ptr()) }) {
            return Err(PluginError::Init(
                "clap_entry.init rejected the path".into(),
            ));
        }
        Ok(Some(entry.deinit))
    })?;
    // SAFETY: the module handle keeps the library mapped for as long as the
    // returned reference is retained by ClapModule.
    let entry: &'static ClapEntry = unsafe { entry_of(&module.library)? };
    Ok(ClapModule {
        _module: module,
        entry,
    })
}

/// SAFETY contract (call sites): the returned reference must not be used
/// after the passed library handle (or its SharedModule) is gone.
unsafe fn entry_of(library: &Library) -> Result<&'static ClapEntry, PluginError> {
    // SAFETY: symbol lookup on a live library; the plugin guarantees the
    // entry object outlives the library mapping.
    let symbol = unsafe { library.get::<*const ClapEntry>(CLAP_ENTRY_SYMBOL) }
        .map_err(|_| PluginError::Entry("clap_entry symbol missing".into()))?;
    let entry = *symbol;
    if entry.is_null() {
        return Err(PluginError::Entry("clap_entry is null".into()));
    }
    // SAFETY: see above.
    Ok(unsafe { &*entry })
}

struct TimerEntry {
    id: u32,
    period: Duration,
    next_fire: Instant,
}

#[derive(Default)]
struct TimerRegistry {
    next_id: u32,
    entries: Vec<TimerEntry>,
}

struct ClapHostState {
    main_thread_tag: AtomicU64,
    audio_thread_tag: AtomicU64,
    processing_started: AtomicBool,
    callback_requested: AtomicBool,
    flush_requested: AtomicBool,
    timers: Mutex<TimerRegistry>,
    callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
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

fn host_boxed(host_state: *mut ClapHostState) -> Box<ClapHost> {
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
struct EventQueue {
    list: ClapInputEvents,
    events: Box<[ClapEventParamValue]>,
    len: u32,
}

unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    let queue = unsafe { (*list).ctx as *const EventQueue };
    if queue.is_null() {
        return 0;
    }
    // SAFETY: ctx points at the EventQueue owning this list (set at
    // construction, before any plugin call).
    unsafe { (*queue).len }
}
unsafe extern "C" fn events_get(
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
struct OutEventQueue {
    list: ClapOutputEvents,
    tx: Producer<PluginParamEvent>,
    dirty: Arc<AtomicBool>,
}

unsafe extern "C" fn out_events_try_push(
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

unsafe extern "C" fn noop_out_events_try_push(
    _list: *const ClapOutputEvents,
    _event: *const ClapEventHeader,
) -> bool {
    true
}

struct ClapCore {
    _module: Arc<ClapModule>,
    plugin: *const ClapPlugin,
    _host: Box<ClapHost>,
    host_state: *mut ClapHostState,
}

unsafe impl Send for ClapCore {}
unsafe impl Sync for ClapCore {}

impl Drop for ClapCore {
    fn drop(&mut self) {
        let host_state = unsafe { &*self.host_state };
        // SAFETY: any audio/GUI consumers have already joined before final
        // ClapCore drop; unwind according to CLAP lifecycle.
        unsafe {
            if host_state.processing_started.load(Ordering::Acquire) {
                ClapPlugin::stop_processing(self.plugin);
            }
            ClapPlugin::deactivate(self.plugin);
            ClapPlugin::destroy(self.plugin);
            drop(Box::from_raw(self.host_state));
        }
    }
}

pub(crate) struct ClapAudio {
    descriptor: PluginDescriptor,
    core: Arc<ClapCore>,
    latency: u32,
    /// Flattened channel-pointer table per direction: the main port's
    /// channels first, then every auxiliary port's channels in descriptor
    /// order. Box storage never moves, so each port buffer's `data32` run
    /// stays valid for the instance's lifetime; per call only the pointed-to
    /// slots are refreshed.
    input_ptrs: Box<[*mut f32]>,
    output_ptrs: Box<[*mut f32]>,
    /// One buffer per *declared* input port, indexed by the plugin's own
    /// port index (index 0 is the main port). Ports whose `get` failed at
    /// discovery occupy an empty placeholder entry so `audio_inputs_count`
    /// matches the declared count per the official `process.h` contract.
    input_buffers: Box<[ClapAudioBuffer]>,
    /// One buffer per declared output port, same shape as `input_buffers`.
    output_buffers: Box<[ClapAudioBuffer]>,
    /// One backend-owned zero plane per exposed auxiliary input, in
    /// descriptor order: `channels × max-block-frames` samples allocated at
    /// instantiation and never written (design 27 §4.2.4, R-be). The RT path
    /// serves every unconnected — or simply absent — port from here; the
    /// buffer really is zero, so the constant-mask hint set alongside is
    /// truthful.
    aux_zero_planes: Box<[Box<[f32]>]>,
    /// One scratch plane per extra output port, in descriptor order, with
    /// the same bounds as `aux_zero_planes`. Cleared before every call,
    /// handed to the plugin, discarded after: the host never reads it back
    /// on the production path.
    output_zero_planes: Box<[Box<[f32]>]>,
    in_events: Box<EventQueue>,
    out_events: Box<OutEventQueue>,
    ui_to_rt: Consumer<PluginParamEvent>,
    processing_started: bool,
}

// SAFETY: audio half is driven exclusively on one thread at a time (`Engine` RT),
// communicating with `ClapController` via lockless `rtrb` channels and atomics.
unsafe impl Send for ClapAudio {}

pub(crate) struct ClapController {
    descriptor: PluginDescriptor,
    parameters: Vec<PluginParameterSpec>,
    core: Arc<ClapCore>,
    state_ext: Option<&'static ClapState>,
    gui_ext: Option<&'static ClapPluginGui>,
    timer_ext: Option<&'static ClapPluginTimerSupport>,
    params_ext: Option<&'static ClapParams>,
    ui_to_rt: Producer<PluginParamEvent>,
    rt_to_ui: Consumer<PluginParamEvent>,
    dirty: Arc<AtomicBool>,
    editor_created: bool,
    editor_open: bool,
    _not_send: PhantomData<*const ()>,
}

/// `constant_mask` for a `channels`-wide port: the low `channels` bits all
/// set, saturating at 64 (the field is u64, transcribed from the official
/// `audio-buffer.h`). This is CLAP's optimization hint — "every sample of
/// this channel is the same value, read sample 0" — not a silence mark;
/// "constant and zero" is the host/plugin silence convention. Exposed for
/// the white-box test that pins the mask arithmetic.
#[doc(hidden)]
pub fn constant_mask(channels: usize) -> u64 {
    if channels >= 64 {
        u64::MAX
    } else {
        (1u64 << channels) - 1
    }
}

/// One input-port table entry over a prepared channel-pointer run at
/// `ptrs`: `channels` consecutive pointers, each valid for the block's
/// frame count, with the connection verdict folded into `constant_mask`
/// (low `channels` bits all set when nothing is routed into the port, 0
/// when it carries live audio). Kept free of instance state so a unit test
/// can pin the mask arithmetic without instantiating a plugin; the block
/// length itself lives in `ClapProcess::frames_count`, never in the entry.
#[doc(hidden)]
pub fn input_port_entry(ptrs: *mut *mut f32, channels: usize, connected: bool) -> ClapAudioBuffer {
    ClapAudioBuffer {
        data32: ptrs,
        data64: std::ptr::null_mut(),
        channel_count: channels as u32,
        latency: 0,
        constant_mask: if connected {
            0
        } else {
            constant_mask(channels)
        },
    }
}

pub(crate) fn instantiate(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<SplitPluginInstance<ClapAudio, ClapController>, PluginError> {
    let (audio, controller) = instantiate_parts(source, sample_rate, max_block_frames)?;
    Ok(SplitPluginInstance::new(audio, controller))
}

pub(crate) fn instantiate_split(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<SplitPluginPair, PluginError> {
    let (audio, controller) = instantiate_parts(source, sample_rate, max_block_frames)?;
    Ok((Box::new(audio), Box::new(controller)))
}

fn instantiate_parts(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<(ClapAudio, ClapController), PluginError> {
    let module = Arc::new(load_module(&source.path)?);
    // SAFETY: the module handle keeps the entry mapped.
    let factory_ptr = unsafe {
        module
            .entry
            .get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
    };
    if factory_ptr.is_null() {
        return Err(PluginError::Entry(
            "clap.plugin-factory not provided by module".into(),
        ));
    }
    // SAFETY: the factory belongs to the live module and is used while it
    // stays mapped (ClapModule is held by the instance).
    let factory = unsafe { &*(factory_ptr as *const ClapPluginFactory) };
    let count = factory.plugin_count();
    let id = CString::new(source.id.as_str())
        .map_err(|_| PluginError::Entry("plugin id is not a valid C string".into()))?;
    let mut selected: Option<OwnedDescriptor> = None;
    for index in 0..count {
        let info = factory.plugin_descriptor(index);
        if info.is_null() {
            continue;
        }
        // SAFETY: factory-owned descriptor; copied out immediately.
        let owned = unsafe { OwnedDescriptor::read(info) };
        if owned.id == source.id {
            selected = Some(owned);
            break;
        }
    }
    let Some(owned) = selected else {
        return Err(PluginError::Entry(format!(
            "plugin id {:?} not in factory ({count} plugins)",
            source.id
        )));
    };

    let host_state = Box::into_raw(Box::new(ClapHostState {
        main_thread_tag: AtomicU64::new(current_thread_tag()),
        audio_thread_tag: AtomicU64::new(0),
        processing_started: AtomicBool::new(false),
        callback_requested: AtomicBool::new(false),
        flush_requested: AtomicBool::new(false),
        timers: Mutex::default(),
        callbacks: Mutex::default(),
    }));
    let host = host_boxed(host_state);
    // SAFETY: the module keeps the factory live; `host` & `host_state` outlive
    // the plugin inside `ClapCore`.
    let plugin = unsafe { factory.create_plugin(&*host, id.as_ptr()) };
    if plugin.is_null() {
        unsafe { drop(Box::from_raw(host_state)) };
        return Err(PluginError::Init("factory refused create_plugin".into()));
    }
    // SAFETY: the plugin object stays valid until destroy, which runs in
    // ClapCore::drop before the module or host can be released.
    let plugin_ref = unsafe { &*plugin };
    // SAFETY: freshly created plugin.
    if !(unsafe { ClapPlugin::init(plugin) }) {
        unsafe {
            ClapPlugin::destroy(plugin);
            drop(Box::from_raw(host_state));
        }
        return Err(PluginError::Init("plugin.init failed".into()));
    }
    // SAFETY: plugin initialized; extensions are valid until destroy.
    let audio_ports = unsafe { extension::<ClapAudioPorts>(plugin_ref, CLAP_EXT_AUDIO_PORTS) };
    // Design 27 §4.2.4: index 0 is the main port of each direction whatever
    // the MAIN flag reports; later input ports are sidechains. Without the
    // extension the spec default stays a stereo 2/2 processor with no buses.
    let discovered = ports::discover_ports(plugin_ref, audio_ports);
    let (input_channels, output_channels) = discovered.as_ref().map_or((2, 2), |layout| {
        (layout.main_input_channels, layout.main_output_channels)
    });
    // The official header pins the main port at index 0; discovery keeps
    // index 0 regardless, so a flag sitting elsewhere is worth one log line.
    if discovered
        .as_ref()
        .is_some_and(|layout| layout.main_flag_misplaced)
    {
        eprintln!(
            "clap audio ports for {}: CLAP_AUDIO_PORT_IS_MAIN sits off index 0; keeping index 0 as the main port",
            source.path.display()
        );
    }
    if input_channels == 0 || input_channels != output_channels {
        unsafe {
            ClapPlugin::destroy(plugin);
            drop(Box::from_raw(host_state));
        }
        return Err(PluginError::NoAudioPorts {
            input: input_channels,
            output: output_channels,
        });
    }
    // The RT buffer tables are sized from the same enumeration that filled
    // the descriptor: one entry per declared port per direction (the
    // official `process.h` contract matches the buffer count against
    // `clap.audio-ports.count()`), so a failed `get` call leaves a hole
    // rather than shrinking the declared shape.
    let (input_port_count, output_port_count, buses) = match discovered {
        Some(layout) => (
            layout.input_port_count,
            layout.output_port_count,
            layout.buses,
        ),
        // Spec default without `clap.audio-ports`: a stereo 2/2 processor —
        // exactly one main port per direction.
        None => (1, 1, PluginBusLayout::default()),
    };
    // SAFETY: same lifetime class as audio_ports.
    let params_ext = unsafe { extension::<ClapParams>(plugin_ref, CLAP_EXT_PARAMS) };
    let parameters = collect_parameters(plugin_ref, params_ext);
    let latency_ext = unsafe { extension::<ClapLatency>(plugin_ref, CLAP_EXT_LATENCY) };
    let state_ext = unsafe { extension::<ClapState>(plugin_ref, CLAP_EXT_STATE) };
    let gui_ext = unsafe { extension::<ClapPluginGui>(plugin_ref, CLAP_EXT_GUI) };
    let timer_ext =
        unsafe { extension::<ClapPluginTimerSupport>(plugin_ref, CLAP_EXT_TIMER_SUPPORT) };
    let has_editor = gui_ext.is_some();
    let is_synth = owned.is_instrument();

    // SAFETY: initialized plugin. `start_processing` is deferred to the first
    // realtime `process()` call so `clap.thread-check` observes the audio thread.
    if !(unsafe { ClapPlugin::activate(plugin, sample_rate, 1, max_block_frames.max(1)) }) {
        unsafe {
            ClapPlugin::destroy(plugin);
            drop(Box::from_raw(host_state));
        }
        return Err(PluginError::Init(format!(
            "activate({sample_rate} Hz, max {max_block_frames} frames) failed"
        )));
    }

    // CLAP latency is queried while the plugin is active.
    let latency = latency_ext.map_or(0, |ext| unsafe { ext.latency(plugin) });
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: source.path.clone(),
        id: owned.id,
        name: owned.name,
        vendor: owned.vendor,
        version: owned.version,
        input_channels,
        output_channels,
        is_synth,
        has_editor,
        categories: owned.features,
        buses,
    };
    // Channel-pointer plumbing, all allocated here and never on the RT
    // path. The channel-pointer table is flat and never moves (Box storage),
    // so each port entry can point at its own run inside it for the
    // instance's lifetime; per call only the pointed-to slots are refreshed.
    // Inputs: the main port first, then every auxiliary input in descriptor
    // order. Outputs: the main port first, then every aux output — whose
    // runs are re-pointed at the port's scratch plane on every call.
    let main_input_channels = input_channels as usize;
    let mut input_slots = main_input_channels;
    let mut aux_input_offsets = Vec::with_capacity(descriptor.buses.aux_inputs.len());
    for bus in &descriptor.buses.aux_inputs {
        aux_input_offsets.push(input_slots);
        input_slots += bus.channels as usize;
    }
    let mut input_ptrs = vec![std::ptr::null_mut::<f32>(); input_slots].into_boxed_slice();
    let main_output_channels = output_channels as usize;
    let mut output_slots = main_output_channels;
    let mut aux_output_offsets = Vec::with_capacity(descriptor.buses.aux_outputs.len());
    for bus in &descriptor.buses.aux_outputs {
        aux_output_offsets.push(output_slots);
        output_slots += bus.channels as usize;
    }
    let mut output_ptrs = vec![std::ptr::null_mut::<f32>(); output_slots].into_boxed_slice();
    // One table slot per declared port keeps `ClapProcess.audio_inputs` at
    // the plugin's own port indices; the main port sits at index 0 per the
    // official header, holes (ports whose `get` failed at discovery) occupy
    // an empty entry so the count contract holds.
    let mut input_buffers = Vec::with_capacity(input_port_count as usize);
    for index in 0..input_port_count {
        let entry = if index == 0 {
            // The main port carries live audio and is never flagged
            // constant.
            ClapAudioBuffer {
                data32: input_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: input_channels,
                latency: 0,
                constant_mask: 0,
            }
        } else if let Some(slot) = descriptor
            .buses
            .aux_inputs
            .iter()
            .position(|bus| bus.index == index)
        {
            // SAFETY: the run base is inside the never-moving `input_ptrs`
            // storage (the offsets sum exactly to its length). At rest the
            // port counts as unrouted; the RT path stamps the real verdict
            // before the plugin ever sees the entry.
            let base = unsafe { input_ptrs.as_mut_ptr().add(aux_input_offsets[slot]) };
            input_port_entry(
                base,
                descriptor.buses.aux_inputs[slot].channels as usize,
                false,
            )
        } else {
            ClapAudioBuffer {
                data32: std::ptr::null_mut(),
                data64: std::ptr::null_mut(),
                channel_count: 0,
                latency: 0,
                constant_mask: 0,
            }
        };
        input_buffers.push(entry);
    }
    let mut output_buffers = Vec::with_capacity(output_port_count as usize);
    for index in 0..output_port_count {
        let entry = if index == 0 {
            ClapAudioBuffer {
                data32: output_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: output_channels,
                latency: 0,
                constant_mask: 0,
            }
        } else if let Some(slot) = descriptor
            .buses
            .aux_outputs
            .iter()
            .position(|bus| bus.index == index)
        {
            // SAFETY: the run base is inside the never-moving `output_ptrs`
            // storage (the offsets sum exactly to its length).
            let base = unsafe { output_ptrs.as_mut_ptr().add(aux_output_offsets[slot]) };
            ClapAudioBuffer {
                data32: base,
                data64: std::ptr::null_mut(),
                channel_count: descriptor.buses.aux_outputs[slot].channels,
                latency: 0,
                constant_mask: 0,
            }
        } else {
            ClapAudioBuffer {
                data32: std::ptr::null_mut(),
                data64: std::ptr::null_mut(),
                channel_count: 0,
                latency: 0,
                constant_mask: 0,
            }
        };
        output_buffers.push(entry);
    }
    // R-be: one backend-owned zero plane per exposed auxiliary input,
    // allocated here and never written. Until the engine wires the routing
    // (S4b) it hands over `aux_inputs: &[]`, and the RT path substitutes
    // these for every unconnected port with the constant hint set. Each
    // extra output port gets a scratch plane with the same bounds: cleared
    // before every call, discarded after.
    let plane_frames = max_block_frames.max(1) as usize;
    let aux_zero_planes: Box<[Box<[f32]>]> = descriptor
        .buses
        .aux_inputs
        .iter()
        .map(|bus| vec![0.0f32; bus.channels as usize * plane_frames].into_boxed_slice())
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let output_zero_planes: Box<[Box<[f32]>]> = descriptor
        .buses
        .aux_outputs
        .iter()
        .map(|bus| vec![0.0f32; bus.channels as usize * plane_frames].into_boxed_slice())
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let event_capacity = (parameters.len() + 256).max(256);
    let mut in_events = Box::new(EventQueue {
        list: ClapInputEvents {
            ctx: std::ptr::null_mut(),
            size: events_size,
            get: events_get,
        },
        events: vec![ClapEventParamValue::new(0, std::ptr::null_mut(), 0.0); event_capacity]
            .into_boxed_slice(),
        len: 0,
    });
    in_events.list.ctx = std::ptr::addr_of_mut!(*in_events).cast();

    let dirty = Arc::new(AtomicBool::new(false));
    let (ui_to_rt_tx, ui_to_rt_rx) = RingBuffer::new(256);
    let (rt_to_ui_tx, rt_to_ui_rx) = RingBuffer::new(512);
    let mut out_events = Box::new(OutEventQueue {
        list: ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: out_events_try_push,
        },
        tx: rt_to_ui_tx,
        dirty: Arc::clone(&dirty),
    });
    out_events.list.ctx = std::ptr::addr_of_mut!(*out_events).cast();

    let core = Arc::new(ClapCore {
        _module: module,
        plugin,
        _host: host,
        host_state,
    });

    Ok((
        ClapAudio {
            descriptor: descriptor.clone(),
            core: Arc::clone(&core),
            latency,
            input_ptrs,
            output_ptrs,
            input_buffers: input_buffers.into_boxed_slice(),
            output_buffers: output_buffers.into_boxed_slice(),
            aux_zero_planes,
            output_zero_planes,
            in_events,
            out_events,
            ui_to_rt: ui_to_rt_rx,
            processing_started: false,
        },
        ClapController {
            descriptor,
            parameters,
            core,
            state_ext,
            gui_ext,
            timer_ext,
            params_ext,
            ui_to_rt: ui_to_rt_tx,
            rt_to_ui: rt_to_ui_rx,
            dirty,
            editor_created: false,
            editor_open: false,
            _not_send: PhantomData,
        },
    ))
}

/// Owned copy of a factory descriptor, read once while the factory is live.
struct OwnedDescriptor {
    id: String,
    name: String,
    vendor: String,
    version: String,
    features: Vec<String>,
}

impl OwnedDescriptor {
    /// SAFETY: `info` must point at a factory-owned descriptor that stays
    /// valid for the duration of this call.
    unsafe fn read(info: *const ClapPluginDescriptor) -> Self {
        // SAFETY: caller guarantees validity; strings are copied immediately.
        let raw = unsafe { &*info };
        Self {
            id: cstr(raw.id),
            name: cstr(raw.name),
            vendor: cstr(raw.vendor),
            version: cstr(raw.version),
            features: feature_list(raw.features),
        }
    }

    fn is_instrument(&self) -> bool {
        self.features.iter().any(|f| f == "instrument")
    }
}

fn cstr(raw: *const c_char) -> String {
    if raw.is_null() {
        return String::new();
    }
    // SAFETY: CLAP strings are nul-terminated for the descriptor lifetime.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}

fn feature_list(mut features: *const *const c_char) -> Vec<String> {
    let mut collected = Vec::new();
    while !features.is_null() {
        // SAFETY: the features array is nul-pointer terminated.
        unsafe {
            if (*features).is_null() {
                break;
            }
            collected.push(cstr(*features));
            features = features.add(1);
        }
    }
    collected
}

/// SAFETY contract (call sites): the plugin must be initialized and must not
/// be destroyed while the returned extension reference is used. Extensions
/// live exactly as long as the plugin object.
unsafe fn extension<T>(plugin: &ClapPlugin, id: &[u8]) -> Option<&'static T> {
    let ptr = unsafe { extension_bytes(plugin, id) };
    (!ptr.is_null()).then(|| {
        // SAFETY: non-null plugin-owned extension, lifetime per contract.
        unsafe { &*ptr.cast::<T>() }
    })
}

/// SAFETY contract: same lifetime rules as [`extension`].
unsafe fn extension_bytes(plugin: &ClapPlugin, id: &[u8]) -> *const c_void {
    debug_assert!(id.ends_with(b"\0"));
    // SAFETY: the id slice is a compile-time nul-terminated literal; the
    // call itself is a plain ABI dispatch on an initialized plugin.
    unsafe { (plugin.get_extension)(plugin, id.as_ptr().cast()) }
}

fn collect_parameters(plugin: &ClapPlugin, ext: Option<&ClapParams>) -> Vec<PluginParameterSpec> {
    let Some(ext) = ext else { return Vec::new() };
    let mut specs = Vec::new();
    for index in 0..unsafe { ext.count(plugin) } {
        let mut info = ClapParamInfo {
            id: 0,
            flags: 0,
            cookie: std::ptr::null_mut(),
            name: [0; CLAP_NAME_SIZE],
            module: [0; CLAP_PATH_SIZE],
            min_value: 0.0,
            max_value: 1.0,
            default_value: 0.0,
        };
        if !(unsafe { ext.info(plugin, index, &mut info) }) {
            continue;
        }
        if info.flags & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY) != 0 {
            continue;
        }
        specs.push(PluginParameterSpec {
            id: info.id,
            name: cstr(info.name.as_ptr()),
            min: info.min_value,
            max: info.max_value,
            default: info.default_value,
            automatable: info.flags & CLAP_PARAM_IS_AUTOMATABLE != 0,
            stepped: info.flags & CLAP_PARAM_IS_STEPPED != 0,
        });
    }
    specs
}

impl PluginInstance for ClapAudio {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &[]
    }

    fn latency_frames(&self) -> u32 {
        self.latency
    }

    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        let PluginProcessAudio {
            main_inputs: inputs,
            main_outputs: outputs,
            aux_inputs,
        } = audio;
        debug_assert_eq!(inputs.len(), self.descriptor.input_channels as usize);
        debug_assert_eq!(outputs.len(), self.descriptor.output_channels as usize);
        if !self.processing_started {
            let host_state = unsafe { &*self.core.host_state };
            host_state
                .audio_thread_tag
                .store(current_thread_tag(), Ordering::Relaxed);
            // SAFETY: activated plugin receiving first RT audio block.
            if !(unsafe { ClapPlugin::start_processing(self.core.plugin) }) {
                return Err(PluginProcessError::Clap);
            }
            host_state.processing_started.store(true, Ordering::Release);
            self.processing_started = true;
        }
        // Main port: the host always hands over live channel slices, and it
        // is never flagged constant.
        for (slot, channel) in self.input_ptrs.iter_mut().zip(inputs) {
            *slot = channel.as_ptr() as *mut f32;
        }
        for (slot, channel) in self.output_ptrs.iter_mut().zip(outputs.iter_mut()) {
            *slot = channel.as_mut_ptr();
        }
        let block_frames = outputs.first().map_or(0, |c| c.len());
        // Auxiliary input ports (design 27 §4.2.4, R-be): every declared
        // port gets a buffer, so its table entry must present either the
        // caller's slices or the backend's own zero plane — never a stale or
        // unprepared pointer. A missing entry (or one marked unconnected)
        // is served from the plane allocated at instantiation, with the
        // constant hint set; the caller's buffers are then not read at all
        // (`constant_mask` is CLAP's "read sample 0" hint, and the buffer
        // really is zero — that combination is the silence convention).
        // That substitution is what keeps real sidechain plugins safe while
        // the engine still passes `aux_inputs: &[]` (until S4b wires the
        // routing).
        for (slot, bus) in self.descriptor.buses.aux_inputs.iter().enumerate() {
            let native = bus.index as usize;
            let channels = bus.channels as usize;
            if let Some(aux) = aux_inputs.get(slot) {
                debug_assert!(
                    !aux.connected || aux.channels.len() == channels,
                    "connected aux inputs arrive channel-adapted to the declared width"
                );
            }
            // A zero-width port has no rows to fill; its entry already
            // reports channel_count 0 from instantiation.
            if channels == 0 {
                continue;
            }
            // The native index comes from discovery's enumeration while the
            // table length comes from the declared port count read at the
            // same time; a misreporting plugin must not panic the audio
            // thread. Skip an out-of-range port — its would-be slot stays an
            // untouched placeholder.
            let Some(entry) = self.input_buffers.get_mut(native) else {
                continue;
            };
            let plane = &self.aux_zero_planes[slot];
            // SAFETY: the entry's run was stamped at instantiation to this
            // port's `channels` slots inside the never-moving pointer
            // storage.
            let slots = unsafe { std::slice::from_raw_parts_mut(entry.data32, channels) };
            match aux_inputs
                .get(slot)
                .filter(|aux| aux.connected && aux.channels.len() == channels)
            {
                Some(aux) => {
                    for (target, source) in slots.iter_mut().zip(aux.channels) {
                        *target = source.as_ptr() as *mut f32;
                    }
                    entry.constant_mask = 0;
                }
                None => {
                    let frames = plane.len() / channels.max(1);
                    debug_assert!(
                        block_frames <= frames,
                        "block length must not exceed the zero plane's per-row capacity"
                    );
                    for (row, target) in slots.iter_mut().enumerate() {
                        // SAFETY: the plane holds channels × frames samples
                        // and is never written.
                        *target = unsafe { plane.as_ptr().add(row * frames) } as *mut f32;
                    }
                    entry.constant_mask = constant_mask(channels);
                }
            }
        }
        // Extra output ports (design 27 §4.2.4): every declared port gets a
        // buffer, so each aux output is fed the host's own scratch plane —
        // cleared before the call, handed to the plugin, discarded after.
        for (slot, bus) in self.descriptor.buses.aux_outputs.iter().enumerate() {
            let native = bus.index as usize;
            let channels = bus.channels as usize;
            if channels == 0 {
                continue;
            }
            // Same bounds-check defense as the aux inputs above.
            let Some(entry) = self.output_buffers.get_mut(native) else {
                continue;
            };
            let plane = &mut self.output_zero_planes[slot];
            plane.fill(0.0);
            let frames = plane.len() / channels;
            debug_assert!(
                block_frames <= frames,
                "block length must not exceed the scratch plane's per-row capacity"
            );
            // SAFETY: the entry's run was stamped at instantiation to this
            // port's `channels` slots inside the never-moving pointer
            // storage.
            let slots = unsafe { std::slice::from_raw_parts_mut(entry.data32, channels) };
            for (row, target) in slots.iter_mut().enumerate() {
                // SAFETY: the plane holds channels × frames samples.
                *target = unsafe { plane.as_mut_ptr().add(row * frames) };
            }
        }
        let mut count = 0usize;
        while count < self.in_events.events.len() {
            let Ok(event) = self.ui_to_rt.pop() else {
                break;
            };
            self.in_events.events[count] =
                ClapEventParamValue::new(event.parameter, std::ptr::null_mut(), event.value);
            count += 1;
        }
        if count + events.len() > self.in_events.events.len() {
            return Err(PluginProcessError::ParameterCapacity {
                received: count + events.len(),
                capacity: self.in_events.events.len(),
            });
        }
        for event in events {
            self.in_events.events[count] =
                ClapEventParamValue::new(event.parameter, std::ptr::null_mut(), event.value);
            count += 1;
        }
        self.in_events.len = count as u32;

        let process = ClapProcess {
            steady_time: -1,
            frames_count: outputs.first().map_or(0, |c| c.len() as u32),
            transport: std::ptr::null(),
            audio_inputs: self.input_buffers.as_ptr(),
            audio_outputs: self.output_buffers.as_mut_ptr(),
            audio_inputs_count: self.input_buffers.len() as u32,
            audio_outputs_count: self.output_buffers.len() as u32,
            in_events: &self.in_events.list,
            out_events: &mut self.out_events.list,
        };
        // SAFETY: processing started; all plumbing is preallocated.
        let status = unsafe { ClapPlugin::process(self.core.plugin, &process) };
        if status == CLAP_PROCESS_ERROR {
            return Err(PluginProcessError::Clap);
        }
        Ok(())
    }
}

/// Test-only handle over a CLAP instance's audio half. The public
/// `instantiate` entry points return `Box<dyn PluginInstance>` and the trait
/// deliberately has no downcast hook, so the fixture tests that need to
/// observe host-owned scratch planes (the extra output ports, design 27
/// §4.2.4) drive the concrete audio half through this wrapper instead of
/// reaching into a trait object. The controller half is dropped up front:
/// its `Drop` only reaches the plugin through an open editor, which the
/// harness never creates, and the audio half keeps the shared `ClapCore`
/// alive, so teardown still happens on the test thread that drops this
/// struct.
#[doc(hidden)]
pub struct ClapTestInstance {
    audio: Option<ClapAudio>,
}

#[doc(hidden)]
impl ClapTestInstance {
    pub fn instantiate(
        source: &PluginDescriptor,
        sample_rate: f64,
        max_block_frames: u32,
    ) -> Result<Self, PluginError> {
        let (audio, controller) = instantiate_parts(source, sample_rate, max_block_frames)?;
        drop(controller);
        Ok(Self { audio: Some(audio) })
    }

    /// Read-only view of one extra output port's scratch plane (a host-owned
    /// buffer, never plugin memory), indexed in descriptor
    /// `buses.aux_outputs` order. The plugin may have written into it during
    /// the last `process` call; the host merely observes.
    pub fn aux_output_plane(&self, slot: usize) -> Option<&[f32]> {
        let plane = self.audio.as_ref()?.output_zero_planes.get(slot)?;
        Some(plane)
    }

    /// Write `value` across one scratch plane so a following `process` call
    /// proves its clear-before-call: frames the fixture never writes must
    /// come back zero, and only the host's unconditional clear can zero them.
    pub fn poison_aux_output_plane(&mut self, slot: usize, value: f32) {
        if let Some(plane) = self
            .audio
            .as_mut()
            .and_then(|audio| audio.output_zero_planes.get_mut(slot))
        {
            plane.fill(value);
        }
    }
}

impl PluginInstance for ClapTestInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        self.audio
            .as_ref()
            .expect("the test harness never retires its audio half")
            .descriptor()
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &[]
    }

    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        self.audio
            .as_mut()
            .expect("the test harness never retires its audio half")
            .process(audio, events)
    }
}

impl Drop for ClapController {
    fn drop(&mut self) {
        self.close_editor();
    }
}

impl PluginController for ClapController {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &self.parameters
    }

    fn has_editor(&self) -> bool {
        // Advertised capability only (clap.gui present); open_editor enforces the truth.
        self.gui_ext.is_some()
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
        let Some(gui) = self.gui_ext else {
            return Err(PluginError::Init("plugin does not expose clap.gui".into()));
        };
        let host_state = unsafe { &*self.core.host_state };
        host_state
            .main_thread_tag
            .store(current_thread_tag(), Ordering::Relaxed);
        *host_state
            .callbacks
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(callbacks);

        let api = CLAP_WINDOW_API_WIN32.as_ptr().cast();
        if self.editor_open {
            self.close_editor();
        }
        let result = guarded(&self.descriptor.path, "clap.gui open", || {
            unsafe {
                if !(gui.is_api_supported)(self.core.plugin, api, false) {
                    return Err(PluginError::Init("plugin rejected win32 CLAP GUI".into()));
                }
                if !(gui.create)(self.core.plugin, api, false) {
                    return Err(PluginError::Init("clap.gui.create failed".into()));
                }
            }
            self.editor_created = true;
            unsafe {
                let _ = (gui.set_scale)(self.core.plugin, f64::from(scale.max(0.5)));
                let mut width = 640u32;
                let mut height = 480u32;
                let _ = (gui.get_size)(self.core.plugin, &mut width, &mut height);
                let window = ClapWindow { api, ptr: parent.0 };
                if !(gui.set_parent)(self.core.plugin, &window) {
                    (gui.destroy)(self.core.plugin);
                    self.editor_created = false;
                    return Err(PluginError::Init("clap.gui.set_parent failed".into()));
                }
                let _ = (gui.show)(self.core.plugin);
                self.editor_open = true;
                Ok(EditorSize {
                    width: width.max(100),
                    height: height.max(80),
                })
            }
        });
        match result {
            Ok(inner) => inner,
            Err(err) => Err(err),
        }
    }

    fn close_editor(&mut self) {
        if let Some(gui) = self.gui_ext
            && self.editor_created
        {
            let path = self.descriptor.path.clone();
            let plugin = self.core.plugin;
            let open = self.editor_open;
            let _ = guarded(&path, "clap.gui close", || unsafe {
                if open {
                    let _ = (gui.hide)(plugin);
                }
                (gui.destroy)(plugin);
            });
        }
        self.editor_open = false;
        self.editor_created = false;
        let host_state = unsafe { &*self.core.host_state };
        *host_state
            .callbacks
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn set_editor_scale(&mut self, scale: f32) -> Result<Option<EditorSize>, PluginError> {
        let (Some(gui), true) = (self.gui_ext, self.editor_open) else {
            return Ok(None);
        };
        guarded(&self.descriptor.path, "clap.gui set_scale", || unsafe {
            let _ = (gui.set_scale)(self.core.plugin, f64::from(scale.max(0.5)));
            let mut width = 0u32;
            let mut height = 0u32;
            (gui.get_size)(self.core.plugin, &mut width, &mut height)
                .then_some(EditorSize { width, height })
                .filter(|sz| sz.width >= 100 && sz.height >= 80)
        })
    }

    fn resize_editor(&mut self, size: EditorSize) -> Result<EditorSize, PluginError> {
        let (Some(gui), true) = (self.gui_ext, self.editor_open) else {
            return Ok(size);
        };
        guarded(&self.descriptor.path, "clap.gui resize", || unsafe {
            if !(gui.can_resize)(self.core.plugin) {
                let mut w = size.width;
                let mut h = size.height;
                let _ = (gui.get_size)(self.core.plugin, &mut w, &mut h);
                return EditorSize {
                    width: w.max(100),
                    height: h.max(80),
                };
            }
            let mut w = size.width.max(100);
            let mut h = size.height.max(80);
            let _ = (gui.adjust_size)(self.core.plugin, &mut w, &mut h);
            let _ = (gui.set_size)(self.core.plugin, w, h);
            EditorSize {
                width: w.max(100),
                height: h.max(80),
            }
        })
    }

    fn idle(&mut self) {
        let host_state = unsafe { &*self.core.host_state };
        host_state
            .main_thread_tag
            .store(current_thread_tag(), Ordering::Relaxed);
        let mut saw_rt_param = false;
        while self.rt_to_ui.pop().is_ok() {
            saw_rt_param = true;
        }
        if saw_rt_param {
            let cb = host_state
                .callbacks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(cb) = cb {
                cb.mark_dirty();
            }
        }
        if host_state.callback_requested.swap(false, Ordering::AcqRel) {
            let plugin = self.core.plugin;
            let _ = guarded(&self.descriptor.path, "clap.on_main_thread", || unsafe {
                ((*plugin).on_main_thread)(plugin);
            });
        }
        if let Some(timer_ext) = self.timer_ext {
            let now = Instant::now();
            let due_ids: Vec<u32> = {
                let mut timers = host_state.timers.lock().unwrap_or_else(|p| p.into_inner());
                timers
                    .entries
                    .iter_mut()
                    .filter_map(|entry| {
                        if now >= entry.next_fire {
                            entry.next_fire = now + entry.period;
                            Some(entry.id)
                        } else {
                            None
                        }
                    })
                    .collect()
            };
            for id in due_ids {
                let plugin = self.core.plugin;
                let _ = guarded(&self.descriptor.path, "clap.timer.on_timer", || unsafe {
                    (timer_ext.on_timer)(plugin, id);
                });
            }
        }
        if host_state.flush_requested.swap(false, Ordering::AcqRel)
            && !host_state.processing_started.load(Ordering::Acquire)
            && let Some(params) = self.params_ext
        {
            let empty_in = ClapInputEvents {
                ctx: std::ptr::null_mut(),
                size: empty_events_size,
                get: empty_events_get,
            };
            let noop_out = ClapOutputEvents {
                ctx: std::ptr::null_mut(),
                try_push: noop_out_events_try_push,
            };
            let plugin = self.core.plugin;
            let _ = guarded(&self.descriptor.path, "clap.params.flush", || unsafe {
                (params.flush)(plugin, &empty_in, &noop_out);
            });
        }
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        let host_state = unsafe { &*self.core.host_state };
        host_state
            .main_thread_tag
            .store(current_thread_tag(), Ordering::Relaxed);
        let path = self.descriptor.path.clone();
        guarded(&path, "clap_state load", || {
            let Some(ext) = self.state_ext else {
                return Ok(());
            };
            let mut remaining = state;
            let stream = ClapIstream {
                ctx: std::ptr::from_mut(&mut remaining).cast(),
                read: istream_read,
            };
            if !(unsafe { ext.load(self.core.plugin, &stream) }) {
                return Err(PluginError::State("clap_state load returned false".into()));
            }
            if let Some(params_ext) = self.params_ext {
                for param in &self.parameters {
                    let mut value = 0.0;
                    if unsafe { (params_ext.get_value)(self.core.plugin, param.id, &mut value) } {
                        let _ = self.ui_to_rt.push(PluginParamEvent {
                            parameter: param.id,
                            value,
                        });
                    }
                }
            }
            Ok(())
        })
        .and_then(|outcome| outcome)
    }

    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        let host_state = unsafe { &*self.core.host_state };
        host_state
            .main_thread_tag
            .store(current_thread_tag(), Ordering::Relaxed);
        guarded(&self.descriptor.path, "clap_state save", || {
            let Some(ext) = self.state_ext else {
                return Ok(None);
            };
            let mut sink = Vec::new();
            let stream = ClapOstream {
                ctx: std::ptr::from_mut(&mut sink).cast(),
                write: ostream_write,
            };
            if !(unsafe { ext.save(self.core.plugin, &stream) }) {
                return Err(PluginError::State("clap_state save returned false".into()));
            }
            Ok(Some(sink))
        })
        .and_then(|outcome| outcome)
    }

    fn preset_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn select_preset(&mut self, index: u32) -> Result<(), PluginError> {
        Err(PluginError::State(format!(
            "CLAP plugin exposes no factory preset at index {index}"
        )))
    }

    fn parameter_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        guarded(&self.descriptor.path, "clap.params get_value", || {
            let ext = self.params_ext?;
            let mut value = 0.0;
            unsafe { (ext.get_value)(self.core.plugin, id, &mut value) }.then_some(value)
        })
    }

    fn take_state_dirty(&mut self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>) {
        self.close_editor();
        drop(audio);
    }
}

unsafe extern "C" fn empty_events_size(_list: *const ClapInputEvents) -> u32 {
    0
}
unsafe extern "C" fn empty_events_get(
    _list: *const ClapInputEvents,
    _index: u32,
) -> *const ClapEventHeader {
    std::ptr::null()
}

unsafe extern "C" fn ostream_write(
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

unsafe extern "C" fn istream_read(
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

/// Scan every plugin descriptor exposed by a CLAP module.
pub(crate) fn scan_descriptors(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let module = load_module(path)?;
    // SAFETY: the module handle keeps the entry mapped.
    let factory_ptr = unsafe {
        module
            .entry
            .get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr().cast())
    };
    if factory_ptr.is_null() {
        return Err(PluginError::Entry(
            "clap.plugin-factory not provided by module".into(),
        ));
    }
    // SAFETY: the factory belongs to the module, which stays alive through
    // this function; descriptors are copied out immediately.
    let factory = unsafe { &*(factory_ptr as *const ClapPluginFactory) };
    let mut descriptors = Vec::new();
    for index in 0..factory.plugin_count() {
        let info = factory.plugin_descriptor(index);
        if info.is_null() {
            continue;
        }
        // SAFETY: factory-owned descriptor, copied immediately.
        let owned = unsafe { OwnedDescriptor::read(info) };
        let is_synth = owned.is_instrument();
        descriptors.push(PluginDescriptor {
            format: PluginFormat::Clap,
            path: path.to_path_buf(),
            id: owned.id.clone(),
            name: owned.name.clone(),
            vendor: owned.vendor,
            version: owned.version,
            // The channel counts require instantiation; scanning reports a
            // stereo default and the live descriptor carries the truth.
            input_channels: 2,
            output_channels: 2,
            is_synth,
            has_editor: false,
            categories: owned.features,
            buses: PluginBusLayout::default(),
        });
    }
    Ok(descriptors)
}
