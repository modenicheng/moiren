//! Self-contained sidechain-ducking test plugin ("Moiren Test Ducker") that
//! declares the same logical class in all three formats from one source:
//! `clap_entry` and `GetPluginFactory` always, and — selected with
//! `--cfg ducker_vst2` — the VST2 `VSTPluginMain` (a VST2 DLL exports
//! exactly one plugin, so the build helper compiles this file twice and the
//! VST2 product is the second binary).
//!
//! Modulation law (design 27 §4.2.6), one shared implementation
//! ([`duck_render`]) called by all three entry points, evaluated per frame
//! without smoothing: `out = main * (1 - 0.5 * max|side|)`. Example: main
//! 0.8 / side 1.0 -> 0.4; main 0.8 / side 0.6 -> 0.56; a silent sidechain
//! passes the main signal through unchanged. An absent sidechain —
//! deactivated (VST3) or not wired by the host (CLAP) — always counts as
//! silence. The VST2 entry is the deliberate exception: a correct host
//! fills every declared pin (unconnected extra inputs ride its zero-plane
//! pointers), so a null sidechain pin pair can only mean a host bug, and
//! the fixture renders it as bit-exact zeros instead of silence — failing
//! the host-side passthrough assertions the way a real plugin
//! dereferencing null would fail loudly.
//!
//! Compiled directly with rustc into a cdylib by the integration tests; it
//! is deliberately an independent ABI transcription (no moiren-plugins
//! dependency), the same role as the gain fixture. The byte-level skeleton
//! the two fixtures share (struct transcriptions, factory/entry boilerplate)
//! is pasted from `common/` via `include!` (audit 09-k6); this file keeps
//! only its own ducking law, sidechain rules, and per-format behavior.
//!
//! Not part of any cargo target; never compiled by the workspace itself.
#![allow(clippy::missing_safety_doc, unsafe_op_in_unsafe_fn)]
// The variant CIDs/names are referenced only under their own `--cfg`
// build, so each single-product build sees unused siblings.
#![allow(dead_code)]

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

/// Width of the main bus pair; the sidechain and tap buses share it.
const CHANNELS: usize = 2;
/// Full-scale sidechain halves the main signal (`1 - 0.5 * s`).
const DUCK_DEPTH: f32 = 0.5;
/// VST3 speaker arrangement `kStereo` (L | R).
const STEREO_ARRANGEMENT: u64 = 0x3;

/// True when the VST3 `silenceFlags` low bits cover every one of
/// `channels` channels. The host sets a flag bit only when the channel's
/// samples are all zero, so a fully flagged sidechain is silence and the
/// sidechain counts as absent (R-ab). A channel count of zero is vacuously
/// silent; counts of 64 and beyond saturate the mask.
fn all_channels_silenced(silence_flags: u64, channels: usize) -> bool {
    let all = if channels >= 64 {
        u64::MAX
    } else {
        (1u64 << channels) - 1
    };
    silence_flags & all == all
}

/// The sidechain as one format's ABI hands it to [`duck_render`]: a raw
/// channel pointer table, the host-reported channel count, and per-channel
/// constant-block flags.
struct Sidechain {
    table: *const *const f32,
    channels: usize,
    /// Bit c set: channel c's samples are all equal, so only sample 0 is
    /// meaningful. This is the CLAP `constant_mask` optimization hint, not
    /// a silence mark — "constant and zero" is the host's silence
    /// convention, while a nonzero DC sidechain is a real signal and ducks.
    /// Formats without such a hint pass 0.
    constants: u64,
}

/// The single implementation of the R-ab modulation law behind all three
/// format entry points: each format's `process` only adapts its ABI
/// buffers into raw channel tables and calls this. Per frame, without
/// smoothing, `out = main * (1 - 0.5 * max|side|)`; a constant-flagged
/// sidechain channel contributes its sample 0 to the max. `side: None`
/// renders as sidechain silence, passing the main signal through
/// bit-exact. `tap` is the optional Side Chain Tap output as a channel
/// table plus width: it mirrors the sidechain signal frame-by-frame
/// (zeros where the sidechain is absent or narrower than the tap).
///
/// SAFETY: host ABI contract — each table holds at least the channel count
/// given here, every channel pointer is valid for `frames` samples, and
/// `main_channels` and the tap width are at most [`CHANNELS`]. Main-in and
/// main-out may alias (in-place folding is frame-safe); the sidechain and
/// tap tables must not fold into `main_out`.
unsafe fn duck_render(
    frames: usize,
    main_in: *const *const f32,
    main_out: *mut *mut f32,
    main_channels: usize,
    side: Option<Sidechain>,
    tap: Option<(*mut *mut f32, usize)>,
) {
    // Per-channel sidechain sample at `frame`; a constant-flagged channel
    // equals its sample 0 in every frame (only ever read inside this loop,
    // so sample 0 exists whenever frames > 0).
    let side_sample = |side: &Sidechain, channel: usize, frame: usize| -> f32 {
        let data = unsafe { *side.table.add(channel) };
        if channel < 64 && side.constants >> channel & 1 == 1 {
            unsafe { *data }
        } else {
            unsafe { *data.add(frame) }
        }
    };
    for frame in 0..frames {
        // Sidechain magnitude for this frame: max |sample| over every
        // channel the host actually handed over (no smoothing).
        let mut side_level = 0.0f32;
        if let Some(side) = &side {
            for channel in 0..side.channels {
                side_level = side_level.max(side_sample(side, channel, frame).abs());
            }
        }
        let depth = 1.0 - DUCK_DEPTH * side_level;
        for channel in 0..main_channels {
            let source = unsafe { *main_in.add(channel) };
            let target = unsafe { *main_out.add(channel) };
            unsafe { *target.add(frame) = *source.add(frame) * depth };
        }
        if let Some((tap_table, tap_channels)) = tap {
            for channel in 0..tap_channels.min(CHANNELS) {
                let target = unsafe { *tap_table.add(channel) };
                let value = match &side {
                    Some(side) if channel < side.channels => side_sample(side, channel, frame),
                    _ => 0.0,
                };
                unsafe { *target.add(frame) = value };
            }
        }
    }
}

// ---------------------------------------------------------------------------
// CLAP
// ---------------------------------------------------------------------------

include!("common/abi_clap.rs");

unsafe extern "C" fn clap_entry_init(_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn clap_entry_deinit() {}
static CLAP_DESCRIPTOR: ClapPluginDescriptor = ClapPluginDescriptor {
    clap_version: CLAP_VERSION_1_2,
    id: c"org.moiren.test.ducker".as_ptr(),
    name: c"Moiren Test Ducker".as_ptr(),
    vendor: c"Moiren".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"sidechain ducker fixture".as_ptr(),
    features: [c"audio-effect".as_ptr(), std::ptr::null()].as_ptr(),
};

unsafe extern "C" fn factory_count(_factory: *const ClapPluginFactory) -> u32 {
    1
}
unsafe extern "C" fn factory_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    match index {
        0 => &CLAP_DESCRIPTOR,
        _ => std::ptr::null(),
    }
}
unsafe extern "C" fn factory_create(
    _factory: *const ClapPluginFactory,
    _host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    let id = unsafe { std::ffi::CStr::from_ptr(plugin_id) };
    if id.to_bytes() != b"org.moiren.test.ducker" {
        return std::ptr::null();
    }
    let plugin = Box::new(ClapPlugin {
        desc: &CLAP_DESCRIPTOR,
        plugin_data: std::ptr::null_mut(),
        init: clap_plugin_init,
        destroy: clap_plugin_destroy,
        activate: clap_plugin_activate,
        deactivate: clap_plugin_noop,
        start_processing: clap_plugin_start,
        stop_processing: clap_plugin_noop,
        reset: clap_plugin_noop,
        process: clap_plugin_process,
        get_extension: clap_plugin_get_extension,
        on_main_thread: clap_plugin_noop,
    });
    Box::into_raw(plugin)
}

unsafe extern "C" fn clap_plugin_noop(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn clap_plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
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
    drop(unsafe { Box::from_raw(plugin as *mut ClapPlugin) });
}

unsafe extern "C" fn clap_plugin_process(
    _plugin: *const ClapPlugin,
    process_ptr: *const ClapProcess,
) -> i32 {
    let process = unsafe { &*process_ptr };
    if process.audio_inputs_count == 0 || process.audio_outputs_count == 0 {
        return 1;
    }
    let main_in = unsafe { &*process.audio_inputs };
    let main_out = unsafe { &mut *process.audio_outputs };
    // Sidechain-absent rules (R-ab): fewer than two buffers, a null
    // sidechain data pointer, or a zero-channel sidechain all render as
    // silence (passthrough).
    //
    // `constant_mask` is an optimization hint, not a silence mark: a set
    // bit c means channel c's samples are all equal, so only sample 0 is
    // read. "Constant and zero" is the host's silence convention — an
    // unwired sidechain arrives zero-filled and constant and ducks
    // nothing, while a real DC sidechain is read and ducks.
    let side = (process.audio_inputs_count >= 2)
        .then(|| unsafe { &*process.audio_inputs.add(1) })
        .filter(|side| !side.data32.is_null() && side.channel_count > 0)
        .map(|side| Sidechain {
            table: side.data32.cast_const().cast(),
            channels: side.channel_count as usize,
            constants: side.constant_mask,
        });
    // Side Chain Tap on the second output port: mirrors the sidechain
    // signal (zeros when it is absent), so a host can prove it
    // records-but-drops non-main outputs. The write path is unreachable on
    // today's host (it hands a single output buffer); the CLAP multi-output
    // port task verifies it at ABI level.
    let tap = (process.audio_outputs_count >= 2)
        .then(|| unsafe { &mut *process.audio_outputs.add(1) })
        .filter(|tap| !tap.data32.is_null())
        .map(|tap| (tap.data32, tap.channel_count as usize));
    unsafe {
        duck_render(
            process.frames_count as usize,
            main_in.data32.cast_const().cast(),
            main_out.data32,
            (main_out.channel_count as usize).min(CHANNELS),
            side,
            tap,
        );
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
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    2
}
unsafe extern "C" fn ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    if index >= 2 {
        return false;
    }
    // Port 0 is the main pair, port 1 the sidechain (in) / Side Chain Tap
    // (out). Only the main ports carry CLAP_AUDIO_PORT_IS_MAIN; ids are
    // arbitrary but unique within one direction.
    let info = unsafe { &mut *info };
    info.id = if is_input { index + 1 } else { index + 3 };
    info.name = [0; 256];
    let name = match (is_input, index) {
        (true, 0) => b"Stereo Input\0".as_slice(),
        (true, _) => b"Stereo Side Chain\0".as_slice(),
        (false, 0) => b"Stereo Output\0".as_slice(),
        (false, _) => b"Side Chain Tap\0".as_slice(),
    };
    for (slot, byte) in name.iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    info.flags = if index == 0 { 1 } else { 0 }; // CLAP_AUDIO_PORT_IS_MAIN
    info.channel_count = CHANNELS as u32;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = 0;
    true
}

static CLAP_AUDIO_PORTS: ClapAudioPorts = ClapAudioPorts {
    count: ports_count,
    get: ports_get,
};

// ---------------------------------------------------------------------------
// VST2 (only in the `--cfg ducker_vst2` product)
// ---------------------------------------------------------------------------

#[cfg(ducker_vst2)]
mod vst2_entry {
    use super::{CHANNELS, Sidechain, duck_render};
    use std::ffi::c_void;

    include!("common/abi_vst2.rs");

    /// The effect carries no parameters or programs; state exists only so
    /// the `object` slot holds a real allocation to free on effClose.
    struct DuckerState;

    const VST_MAGIC: i32 = 0x5673_7450; // 'VstP'
    const VST_PIN_IS_ACTIVE: i32 = 1 << 0;
    const VST_PIN_IS_STEREO: i32 = 1 << 1;

    /// `VstPinProperties` (aeffectx.h): `label[64]`, `flags`,
    /// `arrangementType`, `shortLabel[8]`, `future[48]`.
    #[repr(C)]
    struct VstPinProperties {
        label: [std::ffi::c_char; 64],
        flags: i32,
        arrangement_type: i32,
        short_label: [std::ffi::c_char; 8],
        future: [u8; 48],
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn VSTPluginMain(_callback: Vst2HostCallback) -> *mut AEffect {
        let effect = Box::new(AEffect {
            magic: VST_MAGIC,
            dispatcher: ducker_dispatcher,
            process: vst2_process_accum,
            set_parameter: vst2_set_parameter,
            get_parameter: vst2_get_parameter,
            num_programs: 0,
            num_params: 0,
            // Four input pins (main stereo pair + sidechain stereo pair)
            // against two output pins: today's equal-width host rejects the
            // class; the VST2 multi-input task flips that.
            num_inputs: 4,
            num_outputs: 2,
            flags: 1 << 4, // effFlagsCanReplacing (VST 2.4 requirement)
            reserved1: 0,
            reserved2: 0,
            initial_delay: 0,
            real_qualities: 0,
            off_qualities: 0,
            io_ratio: 0.0,
            object: Box::into_raw(Box::new(DuckerState)).cast(),
            user: std::ptr::null_mut(),
            unique_id: 0x4D74_6431, // 'Mtd1'
            version: 0x0001_0000,
            process_replacing: Some(vst2_process_replacing),
            process_replacing_f64: std::ptr::null(),
            future: [0; 56],
        });
        Box::into_raw(effect)
    }

    unsafe extern "C" fn vst2_set_parameter(_effect: *mut AEffect, _index: i32, _value: f32) {}
    unsafe extern "C" fn vst2_get_parameter(_effect: *mut AEffect, _index: i32) -> f32 {
        0.0
    }

    unsafe extern "C" fn ducker_dispatcher(
        effect: *mut AEffect,
        opcode: i32,
        index: i32,
        _value: isize,
        ptr: *mut c_void,
        _opt: f32,
    ) -> isize {
        match opcode {
            0 => 0, // effOpen
            1 => {
                // effClose: free the effect and its state.
                let boxed = unsafe { Box::from_raw(effect) };
                drop(unsafe { Box::from_raw(boxed.object.cast::<DuckerState>()) });
                0
            }
            33 | 34 => {
                // effGetInputProperties / effGetOutputProperties: the four
                // inputs group into two stereo pairs (main pair on pins 0/1,
                // sidechain on pins 2/3); the first pin of a pair carries
                // VST_PIN_IS_STEREO, every pin VST_PIN_IS_ACTIVE.
                if ptr.is_null() || !(0..4).contains(&index) {
                    return 0;
                }
                let properties = unsafe { &mut *(ptr as *mut VstPinProperties) };
                *properties = VstPinProperties {
                    label: [0; 64],
                    flags: VST_PIN_IS_ACTIVE,
                    arrangement_type: 0,
                    short_label: [0; 8],
                    future: [0; 48],
                };
                let (label, stereo) = match (opcode, index) {
                    (33, 0) => ("Stereo Input", true),
                    (33, 1) => ("Stereo Input", false),
                    (33, 2) => ("Stereo Side Chain", true),
                    (33, 3) => ("Stereo Side Chain", false),
                    (34, 0) => ("Stereo Output", true),
                    (34, 1) => ("Stereo Output", false),
                    _ => return 0,
                };
                for (slot, byte) in format!("{label}\0").bytes().enumerate() {
                    properties.label[slot] = byte as std::ffi::c_char;
                }
                if stereo {
                    properties.flags |= VST_PIN_IS_STEREO;
                }
                1
            }
            35 => 1, // effGetPlugCategory: kPlugCategEffect
            45 => {
                // effGetEffectName
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        b"Moiren Test Ducker\0".as_ptr(),
                        ptr.cast::<u8>(),
                        19,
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
        _effect: *mut AEffect,
        inputs: *const *const f32,
        outputs: *mut *mut f32,
        frames: i32,
    ) {
        let in_left = unsafe { *inputs.add(0) };
        let in_right = unsafe { *inputs.add(1) };
        let out_left = unsafe { *outputs.add(0) };
        let out_right = unsafe { *outputs.add(1) };
        if in_left.is_null() || in_right.is_null() || out_left.is_null() || out_right.is_null() {
            return;
        }
        // Sidechain on pins 2/3. A correct host fills every declared pin —
        // unconnected extra inputs ride its zero-plane pointers — so null
        // sidechain pins can only mean a host bug. Render them as a
        // distinguishable result (bit-exact zero output) instead of
        // silence, so a pointer-table entry left null fails the host-side
        // passthrough assertions the way a real plugin dereferencing null
        // would fail.
        let side_left = unsafe { *inputs.add(2) };
        let side_right = unsafe { *inputs.add(3) };
        if side_left.is_null() || side_right.is_null() {
            for channel in 0..CHANNELS {
                let target = unsafe { *outputs.add(channel) };
                for frame in 0..frames.max(0) as usize {
                    unsafe { *target.add(frame) = 0.0 };
                }
            }
            return;
        }
        let side = Some(Sidechain {
            table: unsafe { inputs.add(2) },
            channels: 2,
            constants: 0,
        });
        unsafe {
            duck_render(
                frames.max(0) as usize,
                inputs,
                outputs,
                CHANNELS,
                side,
                None,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// VST3
// ---------------------------------------------------------------------------

include!("common/abi_vst3.rs");

const DUCKER_CID: TUID = uid(0x6B1C_A3D5, 0x51F0_4E2B, 0x8A45_C7D9, 0xE3B2_60F2);

/// The negative-path VST3 variants the host tests instantiate directly.
/// Each one ships as its own cdylib (the test compiles this source with the
/// matching `--cfg`); the variant cfg swaps the class the factory exposes
/// and the one behavior under test, so the default build — and every scan
/// count pinned against it — stays untouched.
const REFUSE_AUX_ACTIVATION_CID: TUID = uid(0x72C4_E8A9, 0x3B57_9D16, 0xC2E8_4FA3, 0x9157_B6D8);
const NEGOTIATE_AUX_CID: TUID = uid(0x83D5_F7B2, 0x4C69_AE27, 0xD3F9_50B4, 0xA268_C7E9);
const REFUSE_NEGOTIATION_CID: TUID = uid(0x94E6_08C3, 0x5D7A_BF38, 0xE40A_61C5, 0xB379_D8FA);

/// The behavior switch selected at compile time: one variant per cdylib.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DuckerVariant {
    /// The plain sidechain ducker.
    Base,
    /// Rejects `activateBus(.., activate)` on the aux input: the host must
    /// fail the instantiation with a typed, contextual error instead of
    /// keeping a half-active bus table.
    RefuseAuxActivation,
    /// Ships an empty aux-input arrangement and adopts the main's stereo
    /// layout once `setBusArrangements` accepts the host's proposal.
    NegotiateAux,
    /// Ships an empty aux-input arrangement and refuses every proposal:
    /// the bus stays hidden and the plugin loads main-only.
    RefuseNegotiation,
}

#[cfg(not(any(
    ducker_refuse_aux_activation,
    ducker_negotiate_aux,
    ducker_refuse_negotiation
)))]
const VARIANT: DuckerVariant = DuckerVariant::Base;
#[cfg(ducker_refuse_aux_activation)]
const VARIANT: DuckerVariant = DuckerVariant::RefuseAuxActivation;
#[cfg(ducker_negotiate_aux)]
const VARIANT: DuckerVariant = DuckerVariant::NegotiateAux;
#[cfg(ducker_refuse_negotiation)]
const VARIANT: DuckerVariant = DuckerVariant::RefuseNegotiation;

/// The class CID this build's factory exposes.
#[cfg(not(any(
    ducker_refuse_aux_activation,
    ducker_negotiate_aux,
    ducker_refuse_negotiation
)))]
const FACTORY_CID: TUID = DUCKER_CID;
#[cfg(ducker_refuse_aux_activation)]
const FACTORY_CID: TUID = REFUSE_AUX_ACTIVATION_CID;
#[cfg(ducker_negotiate_aux)]
const FACTORY_CID: TUID = NEGOTIATE_AUX_CID;
#[cfg(ducker_refuse_negotiation)]
const FACTORY_CID: TUID = REFUSE_NEGOTIATION_CID;

/// The class name this build's factory exposes.
#[cfg(not(any(
    ducker_refuse_aux_activation,
    ducker_negotiate_aux,
    ducker_refuse_negotiation
)))]
const FACTORY_NAME: &[u8] = b"Moiren Test Ducker\0";
#[cfg(ducker_refuse_aux_activation)]
const FACTORY_NAME: &[u8] = b"Moiren Test Ducker Aux Refusal\0";
#[cfg(ducker_negotiate_aux)]
const FACTORY_NAME: &[u8] = b"Moiren Test Ducker Aux Negotiation\0";
#[cfg(ducker_refuse_negotiation)]
const FACTORY_NAME: &[u8] = b"Moiren Test Ducker No Negotiation\0";

/// Activation state the plugin last saw for its aux input (input bus 1):
/// nonzero while the host keeps the bus active. Only activation writes it
/// and nothing deactivates it, so the exported query below reads a
/// monotonic value.
static AUX_INPUT_STATE: AtomicU32 = AtomicU32::new(0);

/// Activation state of the aux input as the plugin last saw it (nonzero =
/// active). Exposed so the host test can pin the always-on policy — "the
/// aux input is active while process runs" — against the already-mapped
/// fixture module (the OS refcounts one image per path, so the static is
/// the live instance's).
#[cfg(not(ducker_vst2))]
#[unsafe(no_mangle)]
pub extern "C" fn moiren_ducker_aux_input_state() -> u32 {
    AUX_INPUT_STATE.load(Ordering::Relaxed)
}

/// Single-object plugin implementing IComponent, IAudioProcessor and
/// IEditController; interface pointers are fixed offsets into the object.
#[repr(C)]
pub struct FixturePlugin {
    component_vtable: *const ComponentVtable,
    audio_vtable: *const AudioVtable,
    edit_vtable: *const EditVtable,
    refs: AtomicU32,
    /// Set when an accepted `setBusArrangements` adopted the main
    /// arrangement for the aux input; drives what `getBusArrangement`
    /// reports for the negotiation variants. Per instance, so every
    /// instantiation starts arrangement-less.
    aux_negotiated: AtomicU32,
}

fn new_plugin() -> Box<FixturePlugin> {
    Box::new(FixturePlugin {
        component_vtable: &COMPONENT_VTABLE,
        audio_vtable: &AUDIO_VTABLE,
        edit_vtable: &EDIT_VTABLE,
        refs: AtomicU32::new(1),
        aux_negotiated: AtomicU32::new(0),
    })
}

// --- IComponent ---

unsafe extern "system" fn comp_initialize(_this: *mut FixturePlugin, _context: *mut c_void) -> i32 {
    0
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
    media: i32,
    _direction: i32,
) -> i32 {
    // Main pair plus the sidechain/tap aux bus, per direction.
    if media == 0 {
        2 // MEDIA_TYPE_AUDIO
    } else {
        0
    }
}
unsafe extern "system" fn comp_get_bus_info(
    _this: *mut FixturePlugin,
    _media: i32,
    direction: i32,
    index: i32,
    info: *mut BusInfo,
) -> i32 {
    if !(0..2).contains(&index) {
        return 1; // kResultFalse
    }
    let info = unsafe { &mut *info };
    info.media_type = 0;
    info.direction = direction;
    info.channel_count = CHANNELS as i32;
    info.name = [0; 128];
    // Bus names mirror the VST2 pin labels; the sidechain names are the
    // strings the S4 bus-discovery tasks pin in their fixtures.
    let name = match (direction, index) {
        (0, 0) => "Stereo Input",
        (0, _) => "Stereo Side Chain",
        (_, 0) => "Stereo Output",
        (_, _) => "Side Chain Tap",
    };
    for (slot, unit) in name.encode_utf16().enumerate() {
        info.name[slot] = unit;
    }
    info.bus_type = if index == 0 { 0 } else { 1 }; // main | aux
    // Main buses default to active, the sidechain aux input asks to be
    // activated too, and the tap aux output ships inactive: hosts keep it
    // recorded-but-never-activated, which the smoke test pins.
    info.flags = if index == 0 || direction == 0 { 1 } else { 0 }; // kDefaultActive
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
    direction: i32,
    index: i32,
    state: u8,
) -> i32 {
    // The sidechain aux input (input bus 1) records what the host asked
    // last; the exported query turns it into the host test's always-on
    // evidence.
    if direction == 0 && index == 1 {
        AUX_INPUT_STATE.store(u32::from(state != 0), Ordering::Relaxed);
    }
    // The Aux-Refusal variant rejects activating the exposed auxiliary
    // input: the host must fail the instantiation with a typed, contextual
    // error (R-al) instead of keeping a half-active bus table.
    if VARIANT == DuckerVariant::RefuseAuxActivation
        && direction == 0
        && index == 1
        && state != 0
    {
        return 1; // kResultFalse
    }
    0
}
unsafe extern "system" fn comp_set_active(_this: *mut FixturePlugin, _state: u8) -> i32 {
    0
}
unsafe extern "system" fn comp_set_state(_this: *mut FixturePlugin, _stream: *mut BStream) -> i32 {
    0 // no state to read
}
unsafe extern "system" fn comp_get_state(_this: *mut FixturePlugin, _stream: *mut BStream) -> i32 {
    0 // writes zero bytes: the ducker has no state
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
    this: *mut FixturePlugin,
    inputs: *mut u64,
    num_ins: i32,
    outputs: *mut u64,
    num_outs: i32,
) -> i32 {
    // VST3 negotiation contract: accept exactly the declared layout — two
    // stereo buses per direction — and refuse anything else so the host's
    // fallback path stays exercisable against a refusing plugin.
    let declared = |arrangements: *mut u64, count: i32| -> bool {
        count == 2
            && !arrangements.is_null()
            && unsafe { *arrangements.add(0) } == STEREO_ARRANGEMENT
            && unsafe { *arrangements.add(1) } == STEREO_ARRANGEMENT
    };
    // The No-Negotiation variant rejects every proposal: its aux input
    // stays arrangement-less, so the host loads the plugin main-only.
    if VARIANT == DuckerVariant::RefuseNegotiation {
        return 1; // kResultFalse
    }
    if declared(inputs, num_ins) && declared(outputs, num_outs) {
        // The negotiation variants report the adopted stereo arrangement
        // from now on; per-instance flag so every instantiation starts
        // arrangement-less.
        // SAFETY: live audio-interface pointer into a FixturePlugin.
        let plugin = plugin_from_interface(this.cast());
        if !plugin.is_null() {
            unsafe { (*plugin).aux_negotiated.store(1, Ordering::Relaxed) };
        }
        0 // kResultTrue
    } else {
        1 // kResultFalse
    }
}
unsafe extern "system" fn audio_get_bus_arrangement(
    this: *mut FixturePlugin,
    direction: i32,
    index: i32,
    arrangement: *mut u64,
) -> i32 {
    if !(0..2).contains(&index) {
        return 1; // kResultFalse
    }
    // Only the negotiation variants ship an empty INPUT aux arrangement
    // (bus 1) and adopt the main's stereo layout after an accepted
    // setBusArrangements; everything else always reports stereo.
    let negotiation_variant =
        matches!(VARIANT, DuckerVariant::NegotiateAux | DuckerVariant::RefuseNegotiation);
    let stereo = !negotiation_variant || direction != 0 || index != 1 || aux_negotiated(this) != 0;
    unsafe {
        *arrangement = if stereo { STEREO_ARRANGEMENT } else { 0 };
    }
    0
}

/// The per-instance negotiation flag behind the negotiation variants.
/// SAFETY: `this` is a live audio-interface pointer into a FixturePlugin.
unsafe fn aux_negotiated(this: *mut FixturePlugin) -> u32 {
    let plugin = plugin_from_interface(this.cast());
    if plugin.is_null() {
        0
    } else {
        unsafe { (*plugin).aux_negotiated.load(Ordering::Relaxed) }
    }
}
unsafe extern "system" fn audio_can_process_sample_size(
    _this: *mut FixturePlugin,
    size: i32,
) -> i32 {
    if size == 0 { 0 } else { 1 }
}
unsafe extern "system" fn audio_get_latency_samples(_this: *mut FixturePlugin) -> u32 {
    0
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

unsafe extern "system" fn audio_process(
    _interface: *mut FixturePlugin,
    data: *mut ProcessData,
) -> i32 {
    let data = unsafe { &mut *data };
    if data.num_inputs < 1 || data.num_outputs < 1 || data.num_samples <= 0 {
        return 0;
    }
    // Sidechain on input bus 1 with the R-ab absence rules: not handed to
    // the plugin (num_inputs < 2), a null channel table, or every seen
    // channel flagged in silenceFlags (the host marks a channel silent only
    // when its samples are all zero) — all three render as silence.
    let side = (data.num_inputs >= 2)
        .then(|| unsafe { &*data.inputs.add(1) })
        .filter(|side| !side.channel_buffers32.is_null() && side.num_channels > 0)
        .filter(|side| {
            !all_channels_silenced(side.silence_flags, side.num_channels.max(0) as usize)
        })
        .map(|side| Sidechain {
            // silenceFlags needs no per-channel constant shortcut: a set bit
            // means the channel is all zero, which plain per-frame reads
            // observe directly.
            table: side.channel_buffers32.cast_const().cast(),
            channels: side.num_channels.max(0) as usize,
            constants: 0,
        });
    // Side Chain Tap on output bus 1: mirrors the sidechain signal (zeros
    // when it is absent); hosts keep this bus inactive and drop its
    // content. The write path is unreachable on today's host (ProcessData
    // carries a single output bus); the VST3 bus/negotiation task verifies
    // it at ABI level.
    let tap = (data.num_outputs >= 2)
        .then(|| unsafe { &mut *data.outputs.add(1) })
        .filter(|tap| !tap.channel_buffers32.is_null())
        .map(|tap| (tap.channel_buffers32, tap.num_channels.max(0) as usize));

    let main_in = unsafe { &*data.inputs };
    let main_out = unsafe { &mut *data.outputs };
    unsafe {
        duck_render(
            data.num_samples as usize,
            main_in.channel_buffers32.cast_const().cast(),
            main_out.channel_buffers32,
            (main_out.num_channels.max(0) as usize).min(CHANNELS),
            side,
            tap,
        );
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
    _interface: *mut FixturePlugin,
    _stream: *mut BStream,
) -> i32 {
    0 // no state to read
}
unsafe extern "system" fn edit_set_state(
    _interface: *mut FixturePlugin,
    _stream: *mut BStream,
) -> i32 {
    0
}
unsafe extern "system" fn edit_get_state(
    _interface: *mut FixturePlugin,
    _stream: *mut BStream,
) -> i32 {
    0
}

unsafe extern "system" fn edit_get_parameter_count(_this: *mut FixturePlugin) -> i32 {
    0
}
unsafe extern "system" fn edit_get_parameter_info(
    _this: *mut FixturePlugin,
    _index: i32,
    _info: *mut ParameterInfo,
) -> i32 {
    1 // kResultFalse: no parameters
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
    value
}
unsafe extern "system" fn edit_plain_param_to_normalized(
    _this: *mut FixturePlugin,
    _id: u32,
    value: f64,
) -> f64 {
    value
}
unsafe extern "system" fn edit_get_param_normalized(_this: *mut FixturePlugin, _id: u32) -> f64 {
    0.0
}
unsafe extern "system" fn edit_set_param_normalized(
    _this: *mut FixturePlugin,
    _id: u32,
    _value: f64,
) -> i32 {
    0
}
unsafe extern "system" fn edit_set_component_handler(
    _interface: *mut FixturePlugin,
    _handler: *mut c_void,
) -> i32 {
    0
}
unsafe extern "system" fn edit_create_view(
    _interface: *mut FixturePlugin,
    _name: *const c_char,
) -> *mut c_void {
    std::ptr::null_mut() // no editor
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
