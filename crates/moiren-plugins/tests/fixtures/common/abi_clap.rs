// Shared CLAP ABI skeleton for the test fixture cdylibs (audit
// 2026-12-21, 09-k6): the byte-level declarations and entry/factory
// boilerplate both fixtures used to carry as two private copies. Pasted in
// with `include!("common/abi_clap.rs")` at the top of each fixture's CLAP
// section; the fixtures remain independent ABI transcriptions with no
// moiren-plugins dependency — they merely stop duplicating the skeleton
// between themselves, so a slot-order or field fix lands once.
//
// Fixture-provided items this file references (each fixture defines its
// own): the `clap_entry_init` / `clap_entry_deinit` entry hooks, the
// `factory_count` / `factory_descriptor` / `factory_create` callbacks,
// and the `CLAP_DESCRIPTOR` static.
//
// This file carries no `use` statements — a pure text paste needs the
// includer to have `c_char` / `c_void` in scope at the paste point.

#[repr(C)]
pub struct ClapVersion {
    major: u32,
    minor: u32,
    revision: u32,
}
const CLAP_VERSION_1_2: ClapVersion = ClapVersion {
    major: 1,
    minor: 2,
    revision: 10,
};

#[repr(C)]
pub struct ClapEntry {
    clap_version: ClapVersion,
    init: unsafe extern "C" fn(*const c_char) -> bool,
    deinit: unsafe extern "C" fn(),
    get_factory: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

#[repr(C)]
pub struct ClapPluginDescriptor {
    clap_version: ClapVersion,
    id: *const c_char,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    manual_url: *const c_char,
    support_url: *const c_char,
    version: *const c_char,
    description: *const c_char,
    features: *const *const c_char,
}

#[repr(C)]
pub struct ClapPluginFactory {
    get_plugin_count: unsafe extern "C" fn(*const ClapPluginFactory) -> u32,
    get_plugin_descriptor:
        unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    create_plugin: unsafe extern "C" fn(
        *const ClapPluginFactory,
        *const ClapHost,
        *const c_char,
    ) -> *const ClapPlugin,
}

#[repr(C)]
pub struct ClapHost {
    clap_version: ClapVersion,
    host_data: *mut c_void,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    version: *const c_char,
    get_extension: unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void,
    request_restart: unsafe extern "C" fn(*const ClapHost),
    request_process: unsafe extern "C" fn(*const ClapHost),
    request_callback: unsafe extern "C" fn(*const ClapHost),
}

#[repr(C)]
pub struct ClapPlugin {
    desc: *const ClapPluginDescriptor,
    plugin_data: *mut c_void,
    init: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    activate: unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool,
    deactivate: unsafe extern "C" fn(*const ClapPlugin),
    start_processing: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    stop_processing: unsafe extern "C" fn(*const ClapPlugin),
    reset: unsafe extern "C" fn(*const ClapPlugin),
    process: unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32,
    get_extension: unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void,
    on_main_thread: unsafe extern "C" fn(*const ClapPlugin),
}

#[repr(C)]
pub struct ClapAudioBuffer {
    data32: *mut *mut f32,
    data64: *mut *mut f64,
    channel_count: u32,
    latency: u32,
    constant_mask: u64,
}

#[repr(C)]
pub struct ClapProcess {
    steady_time: i64,
    frames_count: u32,
    transport: *const c_void,
    audio_inputs: *const ClapAudioBuffer,
    audio_outputs: *mut ClapAudioBuffer,
    audio_inputs_count: u32,
    audio_outputs_count: u32,
    in_events: *const c_void,
    out_events: *const c_void,
}

#[repr(C)]
pub struct ClapAudioPortInfo {
    id: u32,
    name: [c_char; 256],
    flags: u32,
    channel_count: u32,
    port_type: *const c_char,
    in_place_pair: u32,
}

#[repr(C)]
pub struct ClapAudioPorts {
    count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapAudioPortInfo) -> bool,
}

unsafe extern "C" fn clap_entry_get_factory(factory_id: *const c_char) -> *const c_void {
    if factory_id.is_null() {
        return std::ptr::null();
    }
    let id = unsafe { std::ffi::CStr::from_ptr(factory_id) };
    if id.to_bytes() == b"clap.plugin-factory" {
        &CLAP_FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

#[unsafe(no_mangle)]
pub static clap_entry: ClapEntry = ClapEntry {
    clap_version: CLAP_VERSION_1_2,
    init: clap_entry_init,
    deinit: clap_entry_deinit,
    get_factory: clap_entry_get_factory,
};

// Descriptor strings and feature lists are immutable 'static data.
unsafe impl Sync for ClapPluginDescriptor {}

static CLAP_FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_count,
    get_plugin_descriptor: factory_descriptor,
    create_plugin: factory_create,
};
