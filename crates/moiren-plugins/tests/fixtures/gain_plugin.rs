//! Self-contained gain plugin exporting all three format entry points
//! (`clap_entry`, `VSTPluginMain`, `GetPluginFactory`).
//!
//! Compiled directly with rustc into a cdylib by the integration tests; it
//! is deliberately an independent ABI transcription (no moiren-plugins
//! dependency) so the tests cross-check the host-side mirrors against a
//! second implementation of the same published interfaces. The byte-level
//! skeleton the two fixtures share (struct transcriptions, factory/entry
//! boilerplate) is pasted from `common/` via `include!` (audit 09-k6);
//! this file keeps only its own parameters, DSP, and per-format behavior.
//!
//! Not part of any cargo target; never compiled by the workspace itself.
#![allow(clippy::missing_safety_doc, unsafe_op_in_unsafe_fn)]

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Shared identity and DSP constants
// ---------------------------------------------------------------------------

const CHANNELS: usize = 2;
/// Real-unit gain range for CLAP; VST2/VST3 expose normalized 0..1 mapped
/// over the same span so every format multiplies by the same factor.
const GAIN_MAX: f64 = 4.0;
const DEFAULT_GAIN: f64 = 1.0;
const TEST_LATENCY: u32 = 3;

const DEFAULT_NORMALIZED: f64 = DEFAULT_GAIN / GAIN_MAX;

// ---------------------------------------------------------------------------
// CLAP
// ---------------------------------------------------------------------------

include!("common/abi_clap.rs");

#[repr(C)]
pub struct ClapEventHeader {
    size: u32,
    time: u32,
    space_id: u16,
    event_type: u16,
    flags: u32,
}

#[repr(C)]
pub struct ClapEventParamValue {
    header: ClapEventHeader,
    param_id: u32,
    cookie: *mut c_void,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    value: f64,
}

#[repr(C)]
pub struct ClapInputEvents {
    ctx: *mut c_void,
    size: unsafe extern "C" fn(*const ClapInputEvents) -> u32,
    get: unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader,
}

#[repr(C)]
pub struct ClapParamInfo {
    id: u32,
    flags: u32,
    cookie: *mut c_void,
    name: [c_char; 256],
    module: [c_char; 1024],
    min_value: f64,
    max_value: f64,
    default_value: f64,
}

#[repr(C)]
pub struct ClapParams {
    count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    get_info: unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapParamInfo) -> bool,
    get_value: unsafe extern "C" fn(*const ClapPlugin, u32, *mut f64) -> bool,
    value_to_text: unsafe extern "C" fn(*const ClapPlugin, u32, f64, *mut c_char, u32) -> bool,
    text_to_value: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *mut f64) -> bool,
    flush: unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const c_void),
}

#[repr(C)]
pub struct ClapState {
    save: unsafe extern "C" fn(*const ClapPlugin, *const ClapOstream) -> bool,
    load: unsafe extern "C" fn(*const ClapPlugin, *const ClapIstream) -> bool,
}

#[repr(C)]
pub struct ClapIstream {
    ctx: *mut c_void,
    read: unsafe extern "C" fn(*const ClapIstream, *mut c_void, u64) -> i64,
}

#[repr(C)]
pub struct ClapOstream {
    ctx: *mut c_void,
    write: unsafe extern "C" fn(*const ClapOstream, *const c_void, u64) -> i64,
}

#[repr(C)]
pub struct ClapWindow {
    api: *const c_char,
    ptr: *mut c_void,
}

#[repr(C)]
pub struct ClapGui {
    is_api_supported: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    get_preferred_api:
        unsafe extern "C" fn(*const ClapPlugin, *mut *const c_char, *mut bool) -> bool,
    create: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    set_scale: unsafe extern "C" fn(*const ClapPlugin, f64) -> bool,
    get_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    can_resize: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    get_resize_hints: unsafe extern "C" fn(*const ClapPlugin, *mut c_void) -> bool,
    adjust_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    set_size: unsafe extern "C" fn(*const ClapPlugin, u32, u32) -> bool,
    set_parent: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    set_transient: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    suggest_title: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
    show: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    hide: unsafe extern "C" fn(*const ClapPlugin) -> bool,
}

#[repr(C)]
pub struct ClapHostThreadCheck {
    is_main_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
    is_audio_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
}

#[repr(C)]
struct ClapPluginData {
    gain: f64,
    host: *const ClapHost,
    editor_width: u32,
    editor_height: u32,
    editor_scale: f64,
    editor_parent: *mut c_void,
    gui_shown: bool,
}

static CLAP_MAIN_THREAD_CALLS: AtomicI32 = AtomicI32::new(0);
static CLAP_THREAD_CHECK_OK: AtomicBool = AtomicBool::new(true);

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_clap_main_thread_calls() -> i32 {
    CLAP_MAIN_THREAD_CALLS.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_clap_thread_check_ok() -> bool {
    CLAP_THREAD_CHECK_OK.load(Ordering::SeqCst)
}

#[repr(C)]
pub struct ClapLatency {
    get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

static CLAP_INITS: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" fn clap_entry_init(_path: *const c_char) -> bool {
    CLAP_INITS.fetch_add(1, Ordering::SeqCst);
    true
}
unsafe extern "C" fn clap_entry_deinit() {
    CLAP_INITS.fetch_sub(1, Ordering::SeqCst);
}

static CLAP_DESCRIPTOR: ClapPluginDescriptor = ClapPluginDescriptor {
    clap_version: CLAP_VERSION_1_2,
    id: c"org.moiren.test.gain".as_ptr(),
    name: c"Moiren Test Gain".as_ptr(),
    vendor: c"Moiren".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"gain fixture".as_ptr(),
    features: [c"audio-effect".as_ptr(), std::ptr::null()].as_ptr(),
};

#[cfg(scanner_multi_class)]
static UNSUPPORTED_CLAP_DESCRIPTOR: ClapPluginDescriptor = ClapPluginDescriptor {
    clap_version: CLAP_VERSION_1_2,
    id: c"org.moiren.test.no-input".as_ptr(),
    features: [c"instrument".as_ptr(), std::ptr::null()].as_ptr(),
    ..CLAP_DESCRIPTOR
};

#[cfg(scanner_multi_class)]
static FAILING_CLAP_DESCRIPTOR: ClapPluginDescriptor = ClapPluginDescriptor {
    clap_version: CLAP_VERSION_1_2,
    id: c"org.moiren.test.init-failure".as_ptr(),
    ..CLAP_DESCRIPTOR
};

unsafe extern "C" fn factory_count(_factory: *const ClapPluginFactory) -> u32 {
    if cfg!(scanner_multi_class) { 3 } else { 1 }
}
unsafe extern "C" fn factory_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    match index {
        0 => &CLAP_DESCRIPTOR,
        #[cfg(scanner_multi_class)]
        1 => &UNSUPPORTED_CLAP_DESCRIPTOR,
        #[cfg(scanner_multi_class)]
        2 => &FAILING_CLAP_DESCRIPTOR,
        _ => std::ptr::null(),
    }
}
unsafe extern "C" fn factory_create(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    let id = unsafe { std::ffi::CStr::from_ptr(plugin_id) };
    let descriptor = match id.to_bytes() {
        b"org.moiren.test.gain" => &CLAP_DESCRIPTOR,
        #[cfg(scanner_multi_class)]
        b"org.moiren.test.no-input" => &UNSUPPORTED_CLAP_DESCRIPTOR,
        _ => return std::ptr::null(),
    };
    let data = Box::new(ClapPluginData {
        gain: DEFAULT_GAIN,
        host,
        editor_width: 400,
        editor_height: 300,
        editor_scale: 1.0,
        editor_parent: std::ptr::null_mut(),
        gui_shown: false,
    });
    let plugin = Box::new(ClapPlugin {
        desc: descriptor,
        plugin_data: Box::into_raw(data).cast(),
        init: clap_plugin_init,
        destroy: clap_plugin_destroy,
        activate: clap_plugin_activate,
        deactivate: clap_plugin_noop,
        start_processing: clap_plugin_start,
        stop_processing: clap_plugin_noop,
        reset: clap_plugin_noop,
        process: clap_plugin_process,
        get_extension: clap_plugin_get_extension,
        on_main_thread: clap_plugin_on_main_thread,
    });
    Box::into_raw(plugin)
}

unsafe extern "C" fn clap_thread_check(plugin: *const ClapPlugin) -> Option<&'static ClapHostThreadCheck> {
    let data = unsafe { &*(*plugin).plugin_data.cast::<ClapPluginData>() };
    if data.host.is_null() {
        return None;
    }
    let ext = unsafe { ((*data.host).get_extension)(data.host, c"clap.thread-check".as_ptr()) };
    (!ext.is_null()).then(|| unsafe { &*(ext as *const ClapHostThreadCheck) })
}

unsafe extern "C" fn clap_plugin_noop(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn clap_plugin_init(plugin: *const ClapPlugin) -> bool {
    if let Some(tc) = unsafe { clap_thread_check(plugin) } {
        let host = unsafe { (*(*plugin).plugin_data.cast::<ClapPluginData>()).host };
        if !unsafe { (tc.is_main_thread)(host) } {
            CLAP_THREAD_CHECK_OK.store(false, Ordering::SeqCst);
        }
    }
    true
}
unsafe extern "C" fn clap_plugin_on_main_thread(_plugin: *const ClapPlugin) {
    CLAP_MAIN_THREAD_CALLS.fetch_add(1, Ordering::SeqCst);
}
unsafe extern "C" fn clap_plugin_activate(
    _plugin: *const ClapPlugin,
    _sample_rate: f64,
    _min: u32,
    _max: u32,
) -> bool {
    true
}
unsafe extern "C" fn clap_plugin_start(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn clap_plugin_destroy(plugin: *const ClapPlugin) {
    let boxed = unsafe { Box::from_raw(plugin as *mut ClapPlugin) };
    drop(unsafe { Box::from_raw(boxed.plugin_data.cast::<ClapPluginData>()) });
}

unsafe extern "C" fn clap_plugin_process(
    plugin: *const ClapPlugin,
    process: *const ClapProcess,
) -> i32 {
    if let Some(tc) = unsafe { clap_thread_check(plugin) } {
        let host = unsafe { (*(*plugin).plugin_data.cast::<ClapPluginData>()).host };
        if !unsafe { (tc.is_audio_thread)(host) } {
            CLAP_THREAD_CHECK_OK.store(false, Ordering::SeqCst);
        }
    }
    let process = unsafe { &*process };
    let mut gain = unsafe { (*(*plugin).plugin_data.cast::<ClapPluginData>()).gain } as f32;
    // Parameter events at frame 0 update the block's effective gain.
    if !process.in_events.is_null() {
        let events = unsafe { &*(process.in_events as *const ClapInputEvents) };
        for index in 0..(events.size)(events) {
            let header = (events.get)(events, index);
            if header.is_null() {
                continue;
            }
            let header = unsafe { &*header };
            if header.event_type == 5 {
                let event =
                    unsafe { &*(std::ptr::from_ref(header) as *const ClapEventParamValue) };
                if event.param_id == 0 {
                    gain = event.value as f32;
                    unsafe {
                        (*(*plugin).plugin_data.cast::<ClapPluginData>()).gain = event.value;
                    }
                }
            }
        }
    }
    if process.audio_inputs_count == 0 || process.audio_outputs_count == 0 {
        return 1;
    }
    let input = unsafe { &*process.audio_inputs };
    let output = unsafe { &mut *process.audio_outputs };
    for channel in 0..(output.channel_count as usize).min(CHANNELS) {
        let source = unsafe { *input.data32.add(channel) };
        let target = unsafe { *output.data32.add(channel) };
        for frame in 0..process.frames_count as usize {
            let sample = unsafe { *source.add(frame) };
            if sample.is_nan() {
                return 0; // CLAP_PROCESS_ERROR
            }
            unsafe { *target.add(frame) = sample * gain };
        }
    }
    1
}

unsafe extern "C" fn clap_plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    let id = unsafe { std::ffi::CStr::from_ptr(id) };
    match id.to_bytes() {
        b"clap.audio-ports" => &CLAP_AUDIO_PORTS as *const ClapAudioPorts as *const c_void,
        b"clap.params" => &CLAP_PARAMS as *const ClapParams as *const c_void,
        b"clap.state" => &CLAP_STATE as *const ClapState as *const c_void,
        b"clap.latency" => &CLAP_LATENCY as *const ClapLatency as *const c_void,
        b"clap.gui" => &CLAP_GUI as *const ClapGui as *const c_void,
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    #[cfg(scanner_multi_class)]
    if _is_input && std::ptr::eq(unsafe { (*_plugin).desc }, &UNSUPPORTED_CLAP_DESCRIPTOR) {
        return 0;
    }
    1
}
unsafe extern "C" fn ports_get(
    _plugin: *const ClapPlugin,
    _index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    let info = unsafe { &mut *info };
    info.id = if is_input { 1 } else { 2 };
    info.name = [0; 256];
    info.flags = 1; // CLAP_AUDIO_PORT_IS_MAIN
    let (width, port_type) = if cfg!(scanner_multi_class) { (1, c"mono") } else { (CHANNELS as u32, c"stereo") };
    info.channel_count = width;
    info.port_type = port_type.as_ptr();
    info.in_place_pair = 0;
    true
}

static CLAP_AUDIO_PORTS: ClapAudioPorts = ClapAudioPorts {
    count: ports_count,
    get: ports_get,
};

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    1
}
unsafe extern "C" fn params_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    if index != 0 {
        return false;
    }
    let info = unsafe { &mut *info };
    info.id = 0;
    info.flags = 1 << 5; // CLAP_PARAM_IS_AUTOMATABLE
    info.cookie = std::ptr::null_mut();
    info.name = [0; 256];
    for (slot, byte) in b"Gain\0".iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    info.module = [0; 1024];
    info.min_value = 0.0;
    info.max_value = GAIN_MAX;
    info.default_value = DEFAULT_GAIN;
    true
}
unsafe extern "C" fn params_value(plugin: *const ClapPlugin, _id: u32, out: *mut f64) -> bool {
    *unsafe { &mut *out } = unsafe { (*(*plugin).plugin_data.cast::<ClapPluginData>()).gain };
    true
}
unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    _id: u32,
    _value: f64,
    _out: *mut c_char,
    _capacity: u32,
) -> bool {
    false
}
unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _id: u32,
    _text: *const c_char,
    _out: *mut f64,
) -> bool {
    false
}
unsafe extern "C" fn params_flush(
    _plugin: *const ClapPlugin,
    _input: *const ClapInputEvents,
    _output: *const c_void,
) {
}

static CLAP_PARAMS: ClapParams = ClapParams {
    count: params_count,
    get_info: params_info,
    get_value: params_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOstream) -> bool {
    let gain = unsafe { (*(*plugin).plugin_data.cast::<ClapPluginData>()).gain };
    let bytes = gain.to_le_bytes();
    unsafe {
        ((*stream).write)(stream, bytes.as_ptr() as *const c_void, 8);
    }
    true
}
unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIstream) -> bool {
    let mut bytes = [0u8; 8];
    let read = unsafe { ((*stream).read)(stream, bytes.as_mut_ptr().cast(), 8) };
    if read != 8 {
        return false;
    }
    unsafe {
        (*(*plugin).plugin_data.cast::<ClapPluginData>()).gain = f64::from_le_bytes(bytes);
    }
    true
}

static CLAP_STATE: ClapState = ClapState {
    save: state_save,
    load: state_load,
};

unsafe extern "C" fn latency_get(_plugin: *const ClapPlugin) -> u32 {
    TEST_LATENCY
}

static CLAP_LATENCY: ClapLatency = ClapLatency { get: latency_get };

unsafe extern "C" fn gui_is_api_supported(
    _plugin: *const ClapPlugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    if is_floating || api.is_null() {
        return false;
    }
    unsafe { std::ffi::CStr::from_ptr(api) }.to_bytes() == b"win32"
}
unsafe extern "C" fn gui_get_preferred_api(
    _plugin: *const ClapPlugin,
    api: *mut *const c_char,
    is_floating: *mut bool,
) -> bool {
    unsafe {
        *api = c"win32".as_ptr();
        *is_floating = false;
    }
    true
}
unsafe extern "C" fn gui_create(
    plugin: *const ClapPlugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    if !unsafe { gui_is_api_supported(plugin, api, is_floating) } {
        return false;
    }
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.editor_width = 400;
    data.editor_height = 300;
    data.editor_scale = 1.0;
    true
}
unsafe extern "C" fn gui_destroy(plugin: *const ClapPlugin) {
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.editor_parent = std::ptr::null_mut();
    data.gui_shown = false;
}
unsafe extern "C" fn gui_set_scale(plugin: *const ClapPlugin, scale: f64) -> bool {
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.editor_scale = scale;
    data.editor_width = (400.0 * scale).round() as u32;
    data.editor_height = (300.0 * scale).round() as u32;
    true
}
unsafe extern "C" fn gui_get_size(
    plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    let data = unsafe { &*(*plugin).plugin_data.cast::<ClapPluginData>() };
    unsafe {
        *width = data.editor_width;
        *height = data.editor_height;
    }
    true
}
unsafe extern "C" fn gui_can_resize(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn gui_get_resize_hints(_plugin: *const ClapPlugin, _hints: *mut c_void) -> bool {
    false
}
unsafe extern "C" fn gui_adjust_size(
    _plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    unsafe {
        *width = ((*width + 9) / 10) * 10;
        *height = ((*height + 9) / 10) * 10;
    }
    true
}
unsafe extern "C" fn gui_set_size(plugin: *const ClapPlugin, width: u32, height: u32) -> bool {
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.editor_width = width;
    data.editor_height = height;
    true
}
unsafe extern "C" fn gui_set_parent(
    plugin: *const ClapPlugin,
    window: *const ClapWindow,
) -> bool {
    if window.is_null() {
        return false;
    }
    let ptr = unsafe { (*window).ptr };
    if ptr.is_null() {
        return false;
    }
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.editor_parent = ptr;
    true
}
unsafe extern "C" fn gui_set_transient(
    _plugin: *const ClapPlugin,
    _window: *const ClapWindow,
) -> bool {
    true
}
unsafe extern "C" fn gui_suggest_title(_plugin: *const ClapPlugin, _title: *const c_char) {}
unsafe extern "C" fn gui_show(plugin: *const ClapPlugin) -> bool {
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.gui_shown = true;
    if !data.host.is_null() {
        unsafe { ((*data.host).request_callback)(data.host) };
    }
    true
}
unsafe extern "C" fn gui_hide(plugin: *const ClapPlugin) -> bool {
    let data = unsafe { &mut *(*plugin).plugin_data.cast::<ClapPluginData>() };
    data.gui_shown = false;
    true
}

static CLAP_GUI: ClapGui = ClapGui {
    is_api_supported: gui_is_api_supported,
    get_preferred_api: gui_get_preferred_api,
    create: gui_create,
    destroy: gui_destroy,
    set_scale: gui_set_scale,
    get_size: gui_get_size,
    can_resize: gui_can_resize,
    get_resize_hints: gui_get_resize_hints,
    adjust_size: gui_adjust_size,
    set_size: gui_set_size,
    set_parent: gui_set_parent,
    set_transient: gui_set_transient,
    suggest_title: gui_suggest_title,
    show: gui_show,
    hide: gui_hide,
};

// ---------------------------------------------------------------------------
// VST2
// ---------------------------------------------------------------------------

include!("common/abi_vst2.rs");

#[allow(dead_code)]
unsafe extern "C" fn vst2_audio_master(
    _effect: *mut AEffect,
    opcode: i32,
    _index: i32,
    _value: isize,
    _ptr: *mut c_void,
    _opt: f32,
) -> isize {
    if opcode == 1 {
        2400 // audioMasterVersion
    } else {
        0
    }
}

#[repr(C)]
pub struct Vst2Rect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

/// Per-effect state: the current gain plus the selected factory program.
/// Programs exist so the host's preset surfaces have something real to
/// enumerate and select in the fixture suites.
pub struct Vst2State {
    gain: f64,
    program: i32,
    callback: Vst2HostCallback,
    editor_rect: Vst2Rect,
    editor_open: bool,
}

static LAST_VST2_EFFECT: AtomicUsize = AtomicUsize::new(0);
static VST2_EDIT_IDLE_CALLS: AtomicI32 = AtomicI32::new(0);
static VST2_CAN_DO_SIZE_WINDOW: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst2_edit_idle_calls() -> i32 {
    VST2_EDIT_IDLE_CALLS.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst2_can_do_size_window() -> bool {
    VST2_CAN_DO_SIZE_WINDOW.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst2_simulate_gui_edit(normalized: f32) -> i32 {
    let effect = LAST_VST2_EFFECT.load(Ordering::SeqCst) as *mut AEffect;
    if effect.is_null() {
        return 0;
    }
    unsafe {
        let state = &mut *((*effect).object.cast::<Vst2State>());
        state.gain = f64::from(normalized) * GAIN_MAX;
        (state.callback)(effect, 0, 0, 0, std::ptr::null_mut(), normalized) as i32
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst2_simulate_resize(width: i32, height: i32) -> i32 {
    let effect = LAST_VST2_EFFECT.load(Ordering::SeqCst) as *mut AEffect;
    if effect.is_null() {
        return 0;
    }
    unsafe {
        let state = &mut *((*effect).object.cast::<Vst2State>());
        (state.callback)(
            effect,
            15, // audioMasterSizeWindow
            width,
            height as isize,
            std::ptr::null_mut(),
            0.0,
        ) as i32
    }
}

/// `VST2_PROGRAMS[i]` is the factory program name and `VST2_PROGRAM_GAINS[i]`
/// the gain the program restores, so a host-side selection is observable
/// both through the parameter table and the rendered output.
pub const VST2_PROGRAMS: [&str; 3] = ["Flat", "Boost", "Cut"];
const VST2_PROGRAM_GAINS: [f64; 3] = [1.0, 4.0, 0.5];

fn vst2_program_gain(program: i32) -> f64 {
    VST2_PROGRAM_GAINS
        .get(program as usize)
        .copied()
        .unwrap_or(DEFAULT_GAIN)
}

unsafe extern "C" fn vst2_set_parameter(effect: *mut AEffect, index: i32, value: f32) {
    if index == 0 {
        unsafe {
            (*(*effect).object.cast::<Vst2State>()).gain = value as f64 * GAIN_MAX;
        }
    }
}
unsafe extern "C" fn vst2_get_parameter(effect: *mut AEffect, index: i32) -> f32 {
    if index == 0 {
        let gain = unsafe { (*(*effect).object.cast::<Vst2State>()).gain };
        (gain / GAIN_MAX) as f32
    } else {
        0.0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn VSTPluginMain(callback: Vst2HostCallback) -> *mut AEffect {
    let state = Box::new(Vst2State {
        gain: DEFAULT_GAIN,
        program: 0,
        callback,
        editor_rect: Vst2Rect {
            top: 0,
            left: 0,
            bottom: 280,
            right: 360,
        },
        editor_open: false,
    });
    let effect = Box::new(AEffect {
        magic: 0x5673_7450, // 'VstP'
        dispatcher: vst2_dispatcher_raw,
        process: vst2_process_accum,
        set_parameter: vst2_set_parameter,
        get_parameter: vst2_get_parameter,
        num_programs: VST2_PROGRAMS.len() as i32,
        num_params: 1,
        num_inputs: CHANNELS as i32,
        num_outputs: CHANNELS as i32,
        flags: (1 << 0) | (1 << 4) | (1 << 5), // HAS_EDITOR | CAN_REPLACING | PROGRAM_CHUNKS
        reserved1: 0,
        reserved2: 0,
        initial_delay: TEST_LATENCY as i32,
        real_qualities: 0,
        off_qualities: 0,
        io_ratio: 0.0,
        object: Box::into_raw(state).cast(),
        user: std::ptr::null_mut(),
        unique_id: 0x4D74_6731, // 'Mtg1'
        version: 0x0001_0000,
        process_replacing: Some(vst2_process_replacing),
        process_replacing_f64: std::ptr::null(),
        future: [0; 56],
    });
    Box::into_raw(effect)
}

static CHUNK_BITS: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn vst2_dispatcher_raw(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    _opt: f32,
) -> isize {
    match opcode {
        0 => 0, // effOpen
        1 => {
            // effClose: free the effect and its state.
            let _ = LAST_VST2_EFFECT.compare_exchange(
                effect as usize,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            let boxed = unsafe { Box::from_raw(effect) };
            drop(unsafe { Box::from_raw(boxed.object.cast::<Vst2State>()) });
            0
        }
        13 => {
            // effEditGetRect
            let state = unsafe { &mut *((*effect).object.cast::<Vst2State>()) };
            if !ptr.is_null() {
                unsafe { *(ptr as *mut *mut Vst2Rect) = std::ptr::from_mut(&mut state.editor_rect) };
                1
            } else {
                0
            }
        }
        14 => {
            // effEditOpen
            if ptr.is_null() {
                return 0;
            }
            LAST_VST2_EFFECT.store(effect as usize, Ordering::SeqCst);
            let state = unsafe { &mut *((*effect).object.cast::<Vst2State>()) };
            state.editor_open = true;
            let can = unsafe {
                (state.callback)(
                    effect,
                    37, // audioMasterCanDo
                    0,
                    0,
                    c"sizeWindow".as_ptr().cast_mut().cast(),
                    0.0,
                )
            };
            VST2_CAN_DO_SIZE_WINDOW.store(can == 1, Ordering::SeqCst);
            1
        }
        15 => {
            // effEditClose
            let state = unsafe { &mut *((*effect).object.cast::<Vst2State>()) };
            state.editor_open = false;
            0
        }
        19 => {
            // effEditIdle
            VST2_EDIT_IDLE_CALLS.fetch_add(1, Ordering::SeqCst);
            0
        }
        6 => {
            // effSetProgram: select the program and restore its gain.
            let state = unsafe { (*effect).object.cast::<Vst2State>() };
            if (0..VST2_PROGRAMS.len() as i32).contains(&(value as i32)) {
                unsafe {
                    (*state).program = value as i32;
                    (*state).gain = vst2_program_gain(value as i32);
                }
            }
            0
        }
        8 => {
            // effGetParamName
            if index == 0 && !ptr.is_null() {
                unsafe {
                    std::ptr::copy_nonoverlapping(b"Gain\0".as_ptr(), ptr.cast::<u8>(), 5)
                };
            }
            0
        }
        23 => {
            // effGetChunk (program)
            let gain = unsafe { (*(*effect).object.cast::<Vst2State>()).gain };
            CHUNK_BITS.store(gain.to_bits(), Ordering::SeqCst);
            unsafe {
                *(ptr as *mut *mut c_void) =
                    std::ptr::from_ref(&CHUNK_BITS) as *mut c_void
            };
            8
        }
        24 => {
            // effSetChunk (program): returns 0 like JUCE and much of the
            // real ecosystem — hosts must not read success from this value.
            if value == 8 && !ptr.is_null() {
                let bytes = ptr as *const u8;
                let gain = unsafe { std::ptr::read_unaligned(bytes.cast::<[u8; 8]>()) };
                let gain = f64::from_le_bytes(gain);
                unsafe { (*(*effect).object.cast::<Vst2State>()).gain = gain };
            }
            0
        }
        26 => 1, // effCanBeAutomated
        29 => {
            // effGetProgramNameIndexed
            let named = usize::try_from(index).map(|index| VST2_PROGRAMS.get(index)).ok().flatten();
            if let (Some(name), true) = (named, !ptr.is_null()) {
                let mut written = 0usize;
                for byte in format!("{name}\0").bytes() {
                    unsafe { ptr.cast::<u8>().add(written).write(byte) };
                    written += 1;
                }
                1
            } else {
                0
            }
        }
        45 => {
            // effGetEffectName
            unsafe {
                std::ptr::copy_nonoverlapping(
                    b"Moiren Test Gain\0".as_ptr(),
                    ptr.cast::<u8>(),
                    17,
                )
            };
            1
        }
        47 => {
            // effGetVendorString
            unsafe { std::ptr::copy_nonoverlapping(b"Moiren\0".as_ptr(), ptr.cast::<u8>(), 7) };
            1
        }
        49 => 0x0001_0000, // effGetVendorVersion
        _ => 0,
    }
}

unsafe extern "C" fn vst2_process_replacing(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    frames: i32,
) {
    let gain = unsafe { (*(*effect).object.cast::<Vst2State>()).gain } as f32;
    for channel in 0..CHANNELS {
        let source = unsafe { *inputs.add(channel) };
        let target = unsafe { *outputs.add(channel) };
        for frame in 0..frames.max(0) as usize {
            unsafe { *target.add(frame) = *source.add(frame) * gain };
        }
    }
}

// ---------------------------------------------------------------------------
// VST3
// ---------------------------------------------------------------------------

include!("common/abi_vst3.rs");

const FACTORY_CID: TUID = uid(0x6B1C_A3D4, 0x51F0_4E2B, 0x8A45_C7D9, 0xE3B2_60F1);
const FACTORY_NAME: &[u8] = b"Moiren Test Gain\0";

/// Single-object plugin implementing IComponent, IAudioProcessor and
/// IEditController; interface pointers are fixed offsets into the object.
#[repr(C)]
pub struct FixturePlugin {
    component_vtable: *const ComponentVtable,
    audio_vtable: *const AudioVtable,
    edit_vtable: *const EditVtable,
    refs: AtomicU32,
    /// Normalized 0..1 gain (real gain = normalized * GAIN_MAX).
    normalized: f64,
    handler: *mut c_void,
    last_view: *mut TestPlugView,
}

fn new_plugin() -> Box<FixturePlugin> {
    Box::new(FixturePlugin {
        component_vtable: &COMPONENT_VTABLE,
        audio_vtable: &AUDIO_VTABLE,
        edit_vtable: &EDIT_VTABLE,
        refs: AtomicU32::new(1),
        normalized: DEFAULT_NORMALIZED,
        handler: std::ptr::null_mut(),
        last_view: std::ptr::null_mut(),
    })
}

const F_UNKNOWN_IID: TUID = uid(0, 0, 0xC000_0000, 0x0000_0046);
const I_PLUG_VIEW_IID: TUID = uid(0x5BC3_2507, 0xD060_49EA, 0xA615_1B52, 0x2B75_5B29);
const I_PLUG_FRAME_IID: TUID = uid(0x367F_AF01, 0xAFA9_4693, 0x8D4D_A2A0, 0xED08_82A3);
const I_PLUG_VIEW_CONTENT_SCALE_SUPPORT_IID: TUID =
    uid(0x65ED_9690, 0x8AC4_4525, 0x8AAD_EF7A, 0x72EA_703F);

static LAST_VST3_PLUGIN: AtomicUsize = AtomicUsize::new(0);
static VST3_HANDLER_F_UNKNOWN_OK: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst3_handler_f_unknown_ok() -> bool {
    VST3_HANDLER_F_UNKNOWN_OK.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst3_simulate_gui_edit(normalized: f64) -> i32 {
    let plugin = LAST_VST3_PLUGIN.load(Ordering::SeqCst) as *mut FixturePlugin;
    if plugin.is_null() {
        return 0;
    }
    unsafe {
        (*plugin).normalized = normalized;
        let handler = (*plugin).handler;
        if handler.is_null() {
            return 0;
        }
        #[repr(C)]
        struct HandlerVtable {
            _qi: usize,
            _add_ref: usize,
            _release: usize,
            _begin_edit: usize,
            perform_edit: unsafe extern "system" fn(*mut c_void, u32, f64) -> i32,
        }
        let vtable = *(handler as *const *const HandlerVtable);
        let rc = ((*vtable).perform_edit)(handler, 0, normalized);
        i32::from(rc == 0)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_test_vst3_simulate_resize(width: i32, height: i32) -> i32 {
    let plugin = LAST_VST3_PLUGIN.load(Ordering::SeqCst) as *mut FixturePlugin;
    if plugin.is_null() {
        return 0;
    }
    unsafe {
        let view = (*plugin).last_view;
        if view.is_null() || (*view).frame.is_null() {
            return 0;
        }
        #[repr(C)]
        struct FrameVtable {
            _qi: usize,
            _add_ref: usize,
            _release: usize,
            resize_view: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut ViewRect) -> i32,
        }
        let vtable = *((*view).frame as *const *const FrameVtable);
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let rc = ((*vtable).resize_view)((*view).frame, view.cast(), &mut rect);
        i32::from(rc == 0)
    }
}

// --- IComponent ---

unsafe extern "system" fn comp_initialize(_this: *mut FixturePlugin, context: *mut c_void) -> i32 {
    // Separate VST3 components can ask the host for a message during setup.
    // Require createInstance to return a real reference-counted IMessage.
    const HOST: TUID = uid(0x58E5_95CC, 0xDB2D_4969, 0x8B6A_AF8C, 0x36A6_64E5);
    const MESSAGE: TUID = uid(0x936F_033B, 0xC6C0_47DB, 0xBB08_82F8, 0x13C1_E613);
    #[repr(C)]
    struct HostVtable {
        query: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        get_name: unsafe extern "system" fn(*mut c_void, *mut String128) -> i32,
        create:
            unsafe extern "system" fn(*mut c_void, *const u8, *const u8, *mut *mut c_void) -> i32,
    }
    #[repr(C)]
    struct MessageVtable {
        query: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
        get_id: unsafe extern "system" fn(*mut c_void) -> *const c_char,
        set_id: unsafe extern "system" fn(*mut c_void, *const c_char),
        attributes: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    }
    unsafe {
        let host_vtable = &**context.cast::<*const HostVtable>();
        let mut host = std::ptr::null_mut();
        if (host_vtable.query)(context, HOST.as_ptr(), &mut host) != 0 || host.is_null() {
            return 1;
        }
        let mut message = std::ptr::null_mut();
        let created = (host_vtable.create)(host, MESSAGE.as_ptr(), MESSAGE.as_ptr(), &mut message);
        (host_vtable.release)(host);
        if created != 0 || message.is_null() {
            return 1;
        }
        let message_vtable = &**message.cast::<*const MessageVtable>();
        (message_vtable.set_id)(message, c"fixture".as_ptr());
        let id = (message_vtable.get_id)(message);
        let ok = !id.is_null()
            && std::ffi::CStr::from_ptr(id) == c"fixture"
            && !(message_vtable.attributes)(message).is_null();
        (message_vtable.release)(message);
        i32::from(!ok)
    }
}
unsafe extern "system" fn comp_terminate(_this: *mut FixturePlugin) -> i32 {
    0
}
unsafe extern "system" fn comp_get_controller_class_id(
    _this: *mut FixturePlugin,
    _class_id: *mut u8,
) -> i32 {
    1 // kResultFalse: single-object plugin
}
unsafe extern "system" fn comp_set_io_mode(_this: *mut FixturePlugin, _mode: i32) -> i32 {
    0
}
unsafe extern "system" fn comp_get_bus_count(
    _this: *mut FixturePlugin,
    _media: i32,
    _direction: i32,
) -> i32 {
    1
}
unsafe extern "system" fn comp_get_bus_info(
    _this: *mut FixturePlugin,
    _media: i32,
    direction: i32,
    _index: i32,
    info: *mut BusInfo,
) -> i32 {
    let info = unsafe { &mut *info };
    info.media_type = 0;
    info.direction = direction;
    info.channel_count = CHANNELS as i32;
    info.name = [0; 128];
    info.bus_type = 0; // main
    info.flags = 1; // default active
    0
}
unsafe extern "system" fn comp_get_routing_info(
    _this: *mut FixturePlugin,
    _in_info: *mut c_void,
    _out_info: *mut c_void,
) -> i32 {
    0x8000_4001u32 as i32
}
unsafe extern "system" fn comp_activate_bus(
    _this: *mut FixturePlugin,
    _media: i32,
    _direction: i32,
    _index: i32,
    _state: u8,
) -> i32 {
    0
}
unsafe extern "system" fn comp_set_active(_this: *mut FixturePlugin, _state: u8) -> i32 {
    0
}

fn read_normalized(stream: *mut BStream) -> Option<f64> {
    let mut bytes = [0u8; 8];
    let read = unsafe {
        ((*(*stream).vtable).read)(stream, bytes.as_mut_ptr().cast(), 8, std::ptr::null_mut())
    };
    (read == 0).then(|| f64::from_le_bytes(bytes))
}

fn write_normalized(plugin: *mut FixturePlugin, stream: *mut BStream) -> i32 {
    let bytes = unsafe { (*plugin).normalized }.to_le_bytes();
    unsafe {
        ((*(*stream).vtable).write)(
            stream,
            bytes.as_ptr() as *mut c_void,
            8,
            std::ptr::null_mut(),
        );
    }
    0
}

unsafe extern "system" fn comp_set_state(this: *mut FixturePlugin, stream: *mut BStream) -> i32 {
    match read_normalized(stream) {
        Some(value) => {
            unsafe { (*this).normalized = value };
            0
        }
        None => 0x8000_4005u32 as i32,
    }
}
unsafe extern "system" fn comp_get_state(this: *mut FixturePlugin, stream: *mut BStream) -> i32 {
    write_normalized(this, stream)
}

static COMPONENT_VTABLE: ComponentVtable = ComponentVtable {
    query_interface: plugin_query_interface,
    add_ref: plugin_add_ref,
    release: plugin_release,
    initialize: comp_initialize,
    terminate: comp_terminate,
    get_controller_class_id: comp_get_controller_class_id,
    set_io_mode: comp_set_io_mode,
    get_bus_count: comp_get_bus_count,
    get_bus_info: comp_get_bus_info,
    get_routing_info: comp_get_routing_info,
    activate_bus: comp_activate_bus,
    set_active: comp_set_active,
    set_state: comp_set_state,
    get_state: comp_get_state,
};

// --- IAudioProcessor ---

unsafe extern "system" fn audio_set_bus_arrangements(
    _this: *mut FixturePlugin,
    _inputs: *mut u64,
    _num_ins: i32,
    _outputs: *mut u64,
    _num_outs: i32,
) -> i32 {
    0
}
unsafe extern "system" fn audio_get_bus_arrangement(
    _this: *mut FixturePlugin,
    _direction: i32,
    _index: i32,
    arrangement: *mut u64,
) -> i32 {
    unsafe { *arrangement = 3 }; // stereo
    0
}
unsafe extern "system" fn audio_can_process_sample_size(_this: *mut FixturePlugin, size: i32) -> i32 {
    if size == 0 {
        0
    } else {
        1
    }
}
unsafe extern "system" fn audio_get_latency_samples(_this: *mut FixturePlugin) -> u32 {
    TEST_LATENCY
}
unsafe extern "system" fn audio_setup_processing(
    _this: *mut FixturePlugin,
    _setup: *mut c_void,
) -> i32 {
    0
}
unsafe extern "system" fn audio_set_processing(_this: *mut FixturePlugin, _state: u8) -> i32 {
    0
}

// Host-side parameter-change container mirrors (accessed through their
// vtables only; the objects behind them are host-owned).
#[repr(C)]
pub struct ParamValueQueue {
    vtable: *const QueueVtable,
}
#[repr(C)]
pub struct QueueVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_parameter_id: unsafe extern "system" fn(*mut ParamValueQueue) -> u32,
    get_point_count: unsafe extern "system" fn(*mut ParamValueQueue) -> i32,
    get_point: unsafe extern "system" fn(*mut ParamValueQueue, i32, *mut i32, *mut f64) -> i32,
    add_point: unsafe extern "system" fn(*mut ParamValueQueue, i32, f64, *mut i32) -> i32,
}
#[repr(C)]
pub struct ParameterChanges {
    vtable: *const ChangesVtable,
}
#[repr(C)]
pub struct ChangesVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_parameter_count: unsafe extern "system" fn(*mut ParameterChanges) -> i32,
    get_parameter_data:
        unsafe extern "system" fn(*mut ParameterChanges, i32) -> *mut ParamValueQueue,
    add_parameter_data:
        unsafe extern "system" fn(*mut ParameterChanges, *const u32, *mut i32) -> *mut ParamValueQueue,
}
unsafe extern "system" fn audio_process(interface: *mut FixturePlugin, data: *mut ProcessData) -> i32 {
    // The audio interface pointer is base+8; recover the object first.
    let this = plugin_from_interface(interface.cast::<c_void>());
    let data = unsafe { &mut *data };
    let mut normalized = unsafe { (*this).normalized };
    // Parameter changes: the last point of each queue for param 0 wins.
    if !data.input_parameter_changes.is_null() {
        let changes = unsafe { &*(data.input_parameter_changes as *const ParameterChanges) };
        let count = unsafe { (*changes.vtable).get_parameter_count }(std::ptr::from_ref(changes).cast_mut());
        for index in 0..count {
            let queue = unsafe { (*changes.vtable).get_parameter_data }(std::ptr::from_ref(changes).cast_mut(), index);
            if queue.is_null() {
                continue;
            }
            let queue = unsafe { &*queue };
            if unsafe { (*queue.vtable).get_parameter_id }(std::ptr::from_ref(queue).cast_mut()) == 0 {
                let points = unsafe { (*queue.vtable).get_point_count }(std::ptr::from_ref(queue).cast_mut());
                let mut value = 0.0;
                let mut offset = 0;
                if points > 0
                    && (unsafe { (*queue.vtable).get_point })(
                        std::ptr::from_ref(queue).cast_mut(),
                        points - 1,
                        &mut offset,
                        &mut value,
                    ) == 0
                {
                    normalized = value;
                }
            }
        }
    }
    unsafe { (*this).normalized = normalized };
    let gain = (normalized * GAIN_MAX) as f32;
    for bus in 0..(data.num_inputs.min(data.num_outputs)).max(0) as usize {
        let input = unsafe { &*data.inputs.add(bus) };
        let output = unsafe { &mut *data.outputs.add(bus) };
        for channel in 0..(output.num_channels.max(0) as usize).min(CHANNELS) {
            let source = unsafe { *input.channel_buffers32.add(channel) };
            let target = unsafe { *output.channel_buffers32.add(channel) };
            for frame in 0..(data.num_samples.max(0) as usize) {
                let sample = unsafe { *source.add(frame) };
                if sample.is_nan() {
                    return 3; // kInvalidArgument
                }
                unsafe { *target.add(frame) = sample * gain };
            }
        }
    }
    0
}
unsafe extern "system" fn audio_get_tail_samples(_this: *mut FixturePlugin) -> u32 {
    0
}

static AUDIO_VTABLE: AudioVtable = AudioVtable {
    query_interface: plugin_query_interface,
    add_ref: plugin_add_ref,
    release: plugin_release,
    set_bus_arrangements: audio_set_bus_arrangements,
    get_bus_arrangement: audio_get_bus_arrangement,
    can_process_sample_size: audio_can_process_sample_size,
    get_latency_samples: audio_get_latency_samples,
    setup_processing: audio_setup_processing,
    set_processing: audio_set_processing,
    process: audio_process,
    get_tail_samples: audio_get_tail_samples,
};

// --- IEditController ---

unsafe extern "system" fn edit_initialize(_this: *mut FixturePlugin, _context: *mut c_void) -> i32 {
    0
}
unsafe extern "system" fn edit_terminate(_this: *mut FixturePlugin) -> i32 {
    0
}
unsafe extern "system" fn edit_set_component_state(
    interface: *mut FixturePlugin,
    stream: *mut BStream,
) -> i32 {
    // The edit interface pointer is base+16; recover the object first.
    let this = plugin_from_interface(interface.cast::<c_void>());
    match read_normalized(stream) {
        Some(value) => {
            unsafe { (*this).normalized = value };
            0
        }
        None => 0x8000_4005u32 as i32,
    }
}
unsafe extern "system" fn edit_set_state(interface: *mut FixturePlugin, stream: *mut BStream) -> i32 {
    let this = plugin_from_interface(interface.cast::<c_void>());
    edit_set_component_state(this.cast(), stream)
}
unsafe extern "system" fn edit_get_state(interface: *mut FixturePlugin, stream: *mut BStream) -> i32 {
    // The edit interface pointer is base+16; recover the object first.
    let this = plugin_from_interface(interface.cast::<c_void>());
    write_normalized(this, stream)
}
const VST3_PARAMETER_COUNT: i32 = 130;

unsafe extern "system" fn edit_get_parameter_count(_this: *mut FixturePlugin) -> i32 {
    VST3_PARAMETER_COUNT
}
unsafe extern "system" fn edit_get_parameter_info(
    _this: *mut FixturePlugin,
    index: i32,
    info: *mut ParameterInfo,
) -> i32 {
    if !(0..VST3_PARAMETER_COUNT).contains(&index) {
        return 1;
    }
    let info = unsafe { &mut *info };
    *info = ParameterInfo {
        id: index as u32,
        title: [0; 128],
        short_title: [0; 128],
        units: [0; 128],
        step_count: 0,
        default_normalized_value: DEFAULT_NORMALIZED,
        unit_id: 0,
        flags: 1, // kCanAutomate
    };
    for (slot, unit) in "Gain".encode_utf16().enumerate() {
        info.title[slot] = unit;
    }
    0
}
unsafe extern "system" fn edit_get_param_string_by_value(
    _this: *mut FixturePlugin,
    _id: u32,
    _value: f64,
    _string: *mut String128,
) -> i32 {
    1
}
unsafe extern "system" fn edit_get_param_value_by_string(
    _this: *mut FixturePlugin,
    _id: u32,
    _string: *const TChar,
    _value: *mut f64,
) -> i32 {
    1
}
unsafe extern "system" fn edit_normalized_param_to_plain(
    _this: *mut FixturePlugin,
    _id: u32,
    value: f64,
) -> f64 {
    value * GAIN_MAX
}
unsafe extern "system" fn edit_plain_param_to_normalized(
    _this: *mut FixturePlugin,
    _id: u32,
    value: f64,
) -> f64 {
    value / GAIN_MAX
}
unsafe extern "system" fn edit_get_param_normalized(
    interface: *mut FixturePlugin,
    _id: u32,
) -> f64 {
    let this = plugin_from_interface(interface.cast::<c_void>());
    unsafe { (*this).normalized }
}
unsafe extern "system" fn edit_set_param_normalized(
    interface: *mut FixturePlugin,
    _id: u32,
    value: f64,
) -> i32 {
    let this = plugin_from_interface(interface.cast::<c_void>());
    unsafe { (*this).normalized = value };
    0
}
unsafe extern "system" fn edit_set_component_handler(
    interface: *mut FixturePlugin,
    handler: *mut c_void,
) -> i32 {
    let this = plugin_from_interface(interface.cast::<c_void>());
    unsafe { (*this).handler = handler };
    if !handler.is_null() {
        unsafe {
            let vtable = *(handler as *const *const FUnknownVtable);
            let mut out: *mut c_void = std::ptr::null_mut();
            let rc = ((*vtable).query_interface)(handler, F_UNKNOWN_IID.as_ptr(), &mut out);
            if rc == 0 && !out.is_null() {
                VST3_HANDLER_F_UNKNOWN_OK.store(true, Ordering::SeqCst);
                ((*vtable).release)(out);
            }
        }
    }
    0
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ViewRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
pub struct FUnknownVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
}

#[repr(C)]
pub struct PlugViewVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    is_platform_type_supported: unsafe extern "system" fn(*mut c_void, *const c_char) -> i32,
    attached: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_char) -> i32,
    removed: unsafe extern "system" fn(*mut c_void) -> i32,
    on_wheel: unsafe extern "system" fn(*mut c_void, f32) -> i32,
    on_key_down: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> i32,
    on_key_up: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> i32,
    get_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
    on_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
    on_focus: unsafe extern "system" fn(*mut c_void, u8) -> i32,
    set_frame: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    can_resize: unsafe extern "system" fn(*mut c_void) -> i32,
    check_size_constraint: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
}

#[repr(C)]
pub struct ScaleSupportVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    set_content_scale_factor: unsafe extern "system" fn(*mut c_void, f32) -> i32,
}

#[repr(C)]
pub struct TestPlugView {
    view_vtable: *const PlugViewVtable,
    scale_vtable: *const ScaleSupportVtable,
    refs: AtomicU32,
    owner: *mut FixturePlugin,
    frame: *mut c_void,
    parent: *mut c_void,
    rect: ViewRect,
    scale: f32,
}

const VIEW_SCALE_OFFSET: usize = std::mem::size_of::<usize>();

fn view_from_interface(ptr: *mut c_void) -> *mut TestPlugView {
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    let vt = unsafe { *(ptr as *const *const c_void) };
    if vt == (&PLUG_VIEW_VTABLE as *const PlugViewVtable as *const c_void) {
        ptr as *mut TestPlugView
    } else if vt == (&SCALE_SUPPORT_VTABLE as *const ScaleSupportVtable as *const c_void) {
        (ptr as *mut u8).wrapping_byte_sub(VIEW_SCALE_OFFSET) as *mut TestPlugView
    } else {
        std::ptr::null_mut()
    }
}

unsafe extern "system" fn view_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    let view = view_from_interface(this);
    if view.is_null() || iid.is_null() || obj.is_null() {
        return 0x8000_4002u32 as i32;
    }
    let iid = unsafe { &*(iid as *const TUID) };
    let target = if iid == &I_PLUG_VIEW_IID || iid == &F_UNKNOWN_IID {
        view as *mut c_void
    } else if iid == &I_PLUG_VIEW_CONTENT_SCALE_SUPPORT_IID {
        (view as usize + VIEW_SCALE_OFFSET) as *mut c_void
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        return 0x8000_4002u32 as i32;
    };
    unsafe {
        (*view).refs.fetch_add(1, Ordering::SeqCst);
        *obj = target;
    }
    0
}
unsafe extern "system" fn view_add_ref(this: *mut c_void) -> u32 {
    let view = view_from_interface(this);
    unsafe { (*view).refs.fetch_add(1, Ordering::SeqCst) + 1 }
}
unsafe extern "system" fn view_release(this: *mut c_void) -> u32 {
    let view = view_from_interface(this);
    let prev = unsafe { (*view).refs.fetch_sub(1, Ordering::SeqCst) };
    if prev == 1 {
        let owner = unsafe { (*view).owner };
        if !owner.is_null() && unsafe { (*owner).last_view == view } {
            unsafe { (*owner).last_view = std::ptr::null_mut() };
        }
        drop(unsafe { Box::from_raw(view) });
    }
    prev - 1
}
unsafe extern "system" fn view_is_platform_type_supported(
    _this: *mut c_void,
    type_: *const c_char,
) -> i32 {
    if type_.is_null() {
        return 1;
    }
    if unsafe { std::ffi::CStr::from_ptr(type_) }.to_bytes() == b"HWND" {
        0
    } else {
        1
    }
}
unsafe extern "system" fn view_attached(
    this: *mut c_void,
    parent: *mut c_void,
    type_: *const c_char,
) -> i32 {
    let view = view_from_interface(this);
    if parent.is_null() || unsafe { view_is_platform_type_supported(this, type_) } != 0 {
        return 1;
    }
    unsafe { (*view).parent = parent };
    0
}
unsafe extern "system" fn view_removed(this: *mut c_void) -> i32 {
    let view = view_from_interface(this);
    unsafe { (*view).parent = std::ptr::null_mut() };
    0
}
unsafe extern "system" fn view_noop_f32(_this: *mut c_void, _v: f32) -> i32 {
    0
}
unsafe extern "system" fn view_noop_key(_this: *mut c_void, _c: u16, _k: i16, _m: i16) -> i32 {
    0
}
unsafe extern "system" fn view_get_size(this: *mut c_void, size: *mut ViewRect) -> i32 {
    let view = view_from_interface(this);
    unsafe { *size = (*view).rect };
    0
}
unsafe extern "system" fn view_on_size(this: *mut c_void, new_size: *mut ViewRect) -> i32 {
    let view = view_from_interface(this);
    unsafe { (*view).rect = *new_size };
    0
}
unsafe extern "system" fn view_on_focus(_this: *mut c_void, _state: u8) -> i32 {
    0
}
unsafe extern "system" fn view_set_frame(this: *mut c_void, frame: *mut c_void) -> i32 {
    let view = view_from_interface(this);
    if !frame.is_null() {
        unsafe {
            let vtable = *(frame as *const *const FUnknownVtable);
            let mut out: *mut c_void = std::ptr::null_mut();
            let rc = ((*vtable).query_interface)(frame, I_PLUG_FRAME_IID.as_ptr(), &mut out);
            if rc != 0 {
                return 1;
            }
            ((*vtable).release)(out);
        }
    }
    unsafe { (*view).frame = frame };
    0
}
unsafe extern "system" fn view_can_resize(_this: *mut c_void) -> i32 {
    0
}
unsafe extern "system" fn view_check_size_constraint(
    _this: *mut c_void,
    rect: *mut ViewRect,
) -> i32 {
    let r = unsafe { &mut *rect };
    let w = (r.right - r.left).max(100);
    let h = (r.bottom - r.top).max(80);
    r.right = r.left + ((w + 9) / 10) * 10;
    r.bottom = r.top + ((h + 9) / 10) * 10;
    0
}
unsafe extern "system" fn view_set_content_scale_factor(this: *mut c_void, factor: f32) -> i32 {
    let view = view_from_interface(this);
    unsafe {
        (*view).scale = factor;
        (*view).rect.right = (320.0 * factor).round() as i32;
        (*view).rect.bottom = (240.0 * factor).round() as i32;
    }
    0
}

static PLUG_VIEW_VTABLE: PlugViewVtable = PlugViewVtable {
    query_interface: view_query_interface,
    add_ref: view_add_ref,
    release: view_release,
    is_platform_type_supported: view_is_platform_type_supported,
    attached: view_attached,
    removed: view_removed,
    on_wheel: view_noop_f32,
    on_key_down: view_noop_key,
    on_key_up: view_noop_key,
    get_size: view_get_size,
    on_size: view_on_size,
    on_focus: view_on_focus,
    set_frame: view_set_frame,
    can_resize: view_can_resize,
    check_size_constraint: view_check_size_constraint,
};

static SCALE_SUPPORT_VTABLE: ScaleSupportVtable = ScaleSupportVtable {
    query_interface: view_query_interface,
    add_ref: view_add_ref,
    release: view_release,
    set_content_scale_factor: view_set_content_scale_factor,
};

unsafe extern "system" fn edit_create_view(
    interface: *mut FixturePlugin,
    name: *const c_char,
) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    if unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() != b"editor" {
        return std::ptr::null_mut();
    }
    let this = plugin_from_interface(interface.cast::<c_void>());
    let view = Box::into_raw(Box::new(TestPlugView {
        view_vtable: &PLUG_VIEW_VTABLE,
        scale_vtable: &SCALE_SUPPORT_VTABLE,
        refs: AtomicU32::new(1),
        owner: this,
        frame: std::ptr::null_mut(),
        parent: std::ptr::null_mut(),
        rect: ViewRect {
            left: 0,
            top: 0,
            right: 320,
            bottom: 240,
        },
        scale: 1.0,
    }));
    unsafe { (*this).last_view = view };
    LAST_VST3_PLUGIN.store(this as usize, Ordering::SeqCst);
    view.cast()
}

static EDIT_VTABLE: EditVtable = EditVtable {
    query_interface: plugin_query_interface,
    add_ref: plugin_add_ref,
    release: plugin_release,
    initialize: edit_initialize,
    terminate: edit_terminate,
    set_component_state: edit_set_component_state,
    set_state: edit_set_state,
    get_state: edit_get_state,
    get_parameter_count: edit_get_parameter_count,
    get_parameter_info: edit_get_parameter_info,
    get_param_string_by_value: edit_get_param_string_by_value,
    get_param_value_by_string: edit_get_param_value_by_string,
    normalized_param_to_plain: edit_normalized_param_to_plain,
    plain_param_to_normalized: edit_plain_param_to_normalized,
    get_param_normalized: edit_get_param_normalized,
    set_param_normalized: edit_set_param_normalized,
    set_component_handler: edit_set_component_handler,
    create_view: edit_create_view,
};

// VST3 module-level init pair plus exported counters, so a test can verify
// the host runs `InitDll` once per actual load and defers `ExitDll` to the
// last release. Copies loaded under other names (CLAP/VST2) simply never
// call these exports.
static MODULE_INITS: AtomicI32 = AtomicI32::new(0);
static MODULE_EXITS: AtomicI32 = AtomicI32::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn InitDll() -> bool {
    MODULE_INITS.fetch_add(1, Ordering::SeqCst);
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn ExitDll() {
    MODULE_EXITS.fetch_add(1, Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_module_init_count() -> i32 {
    MODULE_INITS.load(Ordering::SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn moiren_module_exit_count() -> i32 {
    MODULE_EXITS.load(Ordering::SeqCst)
}
