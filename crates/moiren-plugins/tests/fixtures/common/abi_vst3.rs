// Shared VST3 ABI skeleton for the test fixture cdylibs (audit
// 2026-12-21, 09-k6): the type/IID/struct transcriptions, the COM
// reference-counting and factory boilerplate, and the `GetPluginFactory`
// export both fixtures carried as private copies. Pasted in with
// `include!("common/abi_vst3.rs")` at the top of each fixture's VST3
// section; the fixtures remain independent ABI transcriptions with no
// moiren-plugins dependency.
//
// Both fixtures name their single-object plugin type `FixturePlugin`
// (implementing IComponent, IAudioProcessor and IEditController; interface
// pointers are fixed offsets into the object). Fixture-provided items this
// file references: the `FixturePlugin` struct, the
// `COMPONENT_VTABLE` / `AUDIO_VTABLE` / `EDIT_VTABLE` statics, the
// `FACTORY_CID` / `FACTORY_NAME` class identity, and `new_plugin()`.
//
// This file carries no `use` statements — a pure text paste needs the
// includer to have `c_char` / `c_void` / `Ordering` in scope at the paste
// point.

pub type TChar = u16;
pub type String128 = [TChar; 128];
pub type TUID = [u8; 16];

const fn uid(l1: u32, l2: u32, l3: u32, l4: u32) -> TUID {
    [
        (l1 & 0xff) as u8,
        ((l1 >> 8) & 0xff) as u8,
        ((l1 >> 16) & 0xff) as u8,
        ((l1 >> 24) & 0xff) as u8,
        ((l2 >> 16) & 0xff) as u8,
        ((l2 >> 24) & 0xff) as u8,
        (l2 & 0xff) as u8,
        ((l2 >> 8) & 0xff) as u8,
        ((l3 >> 24) & 0xff) as u8,
        ((l3 >> 16) & 0xff) as u8,
        ((l3 >> 8) & 0xff) as u8,
        (l3 & 0xff) as u8,
        ((l4 >> 24) & 0xff) as u8,
        ((l4 >> 16) & 0xff) as u8,
        ((l4 >> 8) & 0xff) as u8,
        (l4 & 0xff) as u8,
    ]
}

const I_COMPONENT_IID: TUID = uid(0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802);
const I_AUDIO_PROCESSOR_IID: TUID = uid(0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D);
const I_EDIT_CONTROLLER_IID: TUID = uid(0xDCD7_BBE3, 0x7742_448D, 0xA874_AACC, 0x979C_759E);
const I_PLUGIN_FACTORY_IID: TUID = uid(0x7A4D_811C, 0x5211_4A1F, 0xAED9_D2EE, 0x0B43_BF9F);
const I_PLUGIN_FACTORY2_IID: TUID = uid(0x0007_B650, 0xF24B_4C0B, 0xA464_EDB9, 0xF00B_2ABB);

pub type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> i32;
pub type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
pub type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
pub struct PClassInfo {
    cid: TUID,
    cardinality: i32,
    category: [c_char; 32],
    name: [c_char; 64],
}

#[repr(C)]
pub struct PClassInfo2 {
    cid: TUID,
    cardinality: i32,
    category: [c_char; 32],
    name: [c_char; 64],
    class_flags: u32,
    sub_categories: [c_char; 128],
    vendor: [c_char; 64],
    version: [c_char; 64],
    sdk_version: [c_char; 64],
}

#[repr(C)]
pub struct AudioBusBuffers {
    num_channels: i32,
    silence_flags: u64,
    channel_buffers32: *mut *mut f32,
}

#[repr(C)]
pub struct ProcessData {
    process_mode: i32,
    symbolic_sample_size: i32,
    num_samples: i32,
    num_inputs: i32,
    num_outputs: i32,
    inputs: *mut AudioBusBuffers,
    outputs: *mut AudioBusBuffers,
    input_parameter_changes: *mut c_void,
    output_parameter_changes: *mut c_void,
    input_events: *mut c_void,
    output_events: *mut c_void,
    process_context: *mut c_void,
}

#[repr(C)]
pub struct BusInfo {
    media_type: i32,
    direction: i32,
    channel_count: i32,
    name: String128,
    bus_type: i32,
    flags: u32,
}

#[repr(C)]
pub struct ParameterInfo {
    id: u32,
    title: String128,
    short_title: String128,
    units: String128,
    step_count: i32,
    default_normalized_value: f64,
    unit_id: i32,
    flags: i32,
}

#[repr(C)]
pub struct BStream {
    vtable: *const BStreamVtable,
}
#[repr(C)]
pub struct BStreamVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    read: unsafe extern "system" fn(*mut BStream, *mut c_void, i32, *mut i32) -> i32,
    write: unsafe extern "system" fn(*mut BStream, *mut c_void, i32, *mut i32) -> i32,
    seek: unsafe extern "system" fn(*mut BStream, i64, i32, *mut i64) -> i32,
    tell: unsafe extern "system" fn(*mut BStream, *mut i64) -> i32,
}

const COMPONENT_OFFSET: usize = 0;
const AUDIO_OFFSET: usize = 8;
const EDIT_OFFSET: usize = 16;

/// Recover the outer object from any of its three interface pointers by
/// matching the first word (vtable pointer) against the known statics.
fn plugin_from_interface(ptr: *mut c_void) -> *mut FixturePlugin {
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    let vtable = unsafe { *(ptr as *const *const c_void) };
    let component = &COMPONENT_VTABLE as *const ComponentVtable as *const c_void;
    let audio = &AUDIO_VTABLE as *const AudioVtable as *const c_void;
    let edit = &EDIT_VTABLE as *const EditVtable as *const c_void;
    let offset = if vtable == component {
        COMPONENT_OFFSET
    } else if vtable == audio {
        AUDIO_OFFSET
    } else if vtable == edit {
        EDIT_OFFSET
    } else {
        return std::ptr::null_mut();
    };
    (ptr as *mut u8).wrapping_byte_sub(offset) as *mut FixturePlugin
}

unsafe extern "system" fn plugin_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    let plugin = plugin_from_interface(this);
    if plugin.is_null() {
        unsafe { *obj = std::ptr::null_mut() };
        return 0x8000_4002u32 as i32;
    }
    let iid = unsafe { &*(iid as *const TUID) };
    let base = plugin as usize;
    let target: *mut c_void = if iid == &I_COMPONENT_IID {
        base as *mut c_void
    } else if iid == &I_AUDIO_PROCESSOR_IID {
        (base + AUDIO_OFFSET) as *mut c_void
    } else if iid == &I_EDIT_CONTROLLER_IID {
        (base + EDIT_OFFSET) as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    if target.is_null() {
        unsafe { *obj = std::ptr::null_mut() };
        return 0x8000_4002u32 as i32;
    }
    unsafe {
        (*plugin).refs.fetch_add(1, Ordering::SeqCst);
        *obj = target;
    }
    0
}

unsafe extern "system" fn plugin_add_ref(this: *mut c_void) -> u32 {
    let plugin = plugin_from_interface(this);
    (unsafe { (*plugin).refs.fetch_add(1, Ordering::SeqCst) }) + 1
}

unsafe extern "system" fn plugin_release(this: *mut c_void) -> u32 {
    let plugin = plugin_from_interface(this);
    let remaining = unsafe { (*plugin).refs.fetch_sub(1, Ordering::SeqCst) } - 1;
    if remaining == 0 {
        drop(unsafe { Box::from_raw(plugin) });
        0
    } else {
        remaining as u32
    }
}

#[repr(C)]
pub struct ComponentVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    initialize: unsafe extern "system" fn(*mut FixturePlugin, *mut c_void) -> i32,
    terminate: unsafe extern "system" fn(*mut FixturePlugin) -> i32,
    get_controller_class_id: unsafe extern "system" fn(*mut FixturePlugin, *mut u8) -> i32,
    set_io_mode: unsafe extern "system" fn(*mut FixturePlugin, i32) -> i32,
    get_bus_count: unsafe extern "system" fn(*mut FixturePlugin, i32, i32) -> i32,
    get_bus_info: unsafe extern "system" fn(*mut FixturePlugin, i32, i32, i32, *mut BusInfo) -> i32,
    get_routing_info:
        unsafe extern "system" fn(*mut FixturePlugin, *mut c_void, *mut c_void) -> i32,
    activate_bus: unsafe extern "system" fn(*mut FixturePlugin, i32, i32, i32, u8) -> i32,
    set_active: unsafe extern "system" fn(*mut FixturePlugin, u8) -> i32,
    set_state: unsafe extern "system" fn(*mut FixturePlugin, *mut BStream) -> i32,
    get_state: unsafe extern "system" fn(*mut FixturePlugin, *mut BStream) -> i32,
}

#[repr(C)]
pub struct AudioVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    set_bus_arrangements:
        unsafe extern "system" fn(*mut FixturePlugin, *mut u64, i32, *mut u64, i32) -> i32,
    get_bus_arrangement: unsafe extern "system" fn(*mut FixturePlugin, i32, i32, *mut u64) -> i32,
    can_process_sample_size: unsafe extern "system" fn(*mut FixturePlugin, i32) -> i32,
    get_latency_samples: unsafe extern "system" fn(*mut FixturePlugin) -> u32,
    setup_processing: unsafe extern "system" fn(*mut FixturePlugin, *mut c_void) -> i32,
    set_processing: unsafe extern "system" fn(*mut FixturePlugin, u8) -> i32,
    process: unsafe extern "system" fn(*mut FixturePlugin, *mut ProcessData) -> i32,
    get_tail_samples: unsafe extern "system" fn(*mut FixturePlugin) -> u32,
}

#[repr(C)]
pub struct EditVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    initialize: unsafe extern "system" fn(*mut FixturePlugin, *mut c_void) -> i32,
    terminate: unsafe extern "system" fn(*mut FixturePlugin) -> i32,
    set_component_state: unsafe extern "system" fn(*mut FixturePlugin, *mut BStream) -> i32,
    set_state: unsafe extern "system" fn(*mut FixturePlugin, *mut BStream) -> i32,
    get_state: unsafe extern "system" fn(*mut FixturePlugin, *mut BStream) -> i32,
    get_parameter_count: unsafe extern "system" fn(*mut FixturePlugin) -> i32,
    get_parameter_info:
        unsafe extern "system" fn(*mut FixturePlugin, i32, *mut ParameterInfo) -> i32,
    get_param_string_by_value:
        unsafe extern "system" fn(*mut FixturePlugin, u32, f64, *mut String128) -> i32,
    get_param_value_by_string:
        unsafe extern "system" fn(*mut FixturePlugin, u32, *const TChar, *mut f64) -> i32,
    normalized_param_to_plain: unsafe extern "system" fn(*mut FixturePlugin, u32, f64) -> f64,
    plain_param_to_normalized: unsafe extern "system" fn(*mut FixturePlugin, u32, f64) -> f64,
    get_param_normalized: unsafe extern "system" fn(*mut FixturePlugin, u32) -> f64,
    set_param_normalized: unsafe extern "system" fn(*mut FixturePlugin, u32, f64) -> i32,
    set_component_handler: unsafe extern "system" fn(*mut FixturePlugin, *mut c_void) -> i32,
    create_view: unsafe extern "system" fn(*mut FixturePlugin, *const c_char) -> *mut c_void,
}

unsafe extern "system" fn factory_query_interface(
    this: *mut c_void,
    iid: *const u8,
    obj: *mut *mut c_void,
) -> i32 {
    let iid = unsafe { &*(iid as *const TUID) };
    // IPluginFactory2 is served by the same single object, like the SDK's
    // CPluginFactory.
    if iid == &I_PLUGIN_FACTORY_IID || iid == &I_PLUGIN_FACTORY2_IID {
        unsafe { *obj = this };
        0
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        0x8000_4002u32 as i32
    }
}
unsafe extern "system" fn factory_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn factory_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn factory_get_factory_info(
    _this: *mut IPluginFactory,
    _info: *mut c_void,
) -> i32 {
    0
}
unsafe extern "system" fn factory_count_classes(_this: *mut IPluginFactory) -> i32 {
    1
}
unsafe extern "system" fn factory_get_class_info(
    _this: *mut IPluginFactory,
    index: i32,
    info: *mut PClassInfo,
) -> i32 {
    if index != 0 {
        return 1;
    }
    let info = unsafe { &mut *info };
    *info = PClassInfo {
        cid: FACTORY_CID,
        cardinality: 1,
        category: [0; 32],
        name: [0; 64],
    };
    for (slot, byte) in b"Audio Module Class\0".iter().enumerate() {
        info.category[slot] = *byte as c_char;
    }
    for (slot, byte) in FACTORY_NAME.iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    0
}
unsafe extern "system" fn factory_get_class_info2(
    _this: *mut IPluginFactory,
    index: i32,
    info: *mut PClassInfo2,
) -> i32 {
    if index != 0 {
        return 1;
    }
    let info = unsafe { &mut *info };
    *info = PClassInfo2 {
        cid: FACTORY_CID,
        cardinality: 1,
        category: [0; 32],
        name: [0; 64],
        class_flags: 0,
        sub_categories: [0; 128],
        vendor: [0; 64],
        version: [0; 64],
        sdk_version: [0; 64],
    };
    for (slot, byte) in b"Audio Module Class\0".iter().enumerate() {
        info.category[slot] = *byte as c_char;
    }
    for (slot, byte) in FACTORY_NAME.iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    for (slot, byte) in b"Fx\0".iter().enumerate() {
        info.sub_categories[slot] = *byte as c_char;
    }
    for (slot, byte) in b"Moiren\0".iter().enumerate() {
        info.vendor[slot] = *byte as c_char;
    }
    for (slot, byte) in b"1.0.0\0".iter().enumerate() {
        info.version[slot] = *byte as c_char;
    }
    for (slot, byte) in b"VST 3.8.1\0".iter().enumerate() {
        info.sdk_version[slot] = *byte as c_char;
    }
    0
}
unsafe extern "system" fn factory_create_instance(
    _this: *mut IPluginFactory,
    cid: *const c_char,
    iid: *const c_char,
    obj: *mut *mut c_void,
) -> i32 {
    let cid = unsafe { &*(cid as *const TUID) };
    let iid = unsafe { &*(iid as *const TUID) };
    if cid != &FACTORY_CID {
        unsafe { *obj = std::ptr::null_mut() };
        return 0x8000_4005u32 as i32;
    }
    let base = Box::into_raw(new_plugin()) as usize;
    let target = if iid == &I_COMPONENT_IID {
        base
    } else if iid == &I_AUDIO_PROCESSOR_IID {
        base + AUDIO_OFFSET
    } else if iid == &I_EDIT_CONTROLLER_IID {
        base + EDIT_OFFSET
    } else {
        drop(unsafe { Box::from_raw(base as *mut FixturePlugin) });
        unsafe { *obj = std::ptr::null_mut() };
        return 0x8000_4002u32 as i32;
    };
    unsafe { *obj = target as *mut c_void };
    0
}

#[repr(C)]
pub struct IPluginFactory {
    vtable: *const FactoryVtable,
}
#[repr(C)]
pub struct FactoryVtable {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_factory_info: unsafe extern "system" fn(*mut IPluginFactory, *mut c_void) -> i32,
    count_classes: unsafe extern "system" fn(*mut IPluginFactory) -> i32,
    get_class_info: unsafe extern "system" fn(*mut IPluginFactory, i32, *mut PClassInfo) -> i32,
    create_instance: unsafe extern "system" fn(
        *mut IPluginFactory,
        cid: *const c_char,
        iid: *const c_char,
        obj: *mut *mut c_void,
    ) -> i32,
    // IPluginFactory2's own slot sits after the full IPluginFactory prefix,
    // exactly as in a C++ object inheriting IPluginFactory2.
    get_class_info2: unsafe extern "system" fn(*mut IPluginFactory, i32, *mut PClassInfo2) -> i32,
}

// The factory and its vtable are immutable static state.
unsafe impl Sync for IPluginFactory {}

static FACTORY_VTABLE: FactoryVtable = FactoryVtable {
    query_interface: factory_query_interface,
    add_ref: factory_add_ref,
    release: factory_release,
    get_factory_info: factory_get_factory_info,
    count_classes: factory_count_classes,
    get_class_info: factory_get_class_info,
    create_instance: factory_create_instance,
    get_class_info2: factory_get_class_info2,
};

static FACTORY: IPluginFactory = IPluginFactory {
    vtable: &FACTORY_VTABLE,
};

#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    &FACTORY as *const IPluginFactory as *mut IPluginFactory
}
