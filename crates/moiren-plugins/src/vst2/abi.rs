//! VST 2.4 C ABI declarations, transcribed from the published interface
//! (aeffectx.h; cross-checked against the rust-vst reference
//! <https://github.com/rust-dsp/rust-vst>, src/api.rs).
//!
//! The official VST2 SDK is no longer distributed by Steinberg; these
//! declarations are the public, widely documented binary interface that
//! existing plugins were built against. No SDK code is included.

use std::os::raw::{c_char, c_void};

pub const VST_MAGIC: i32 = 0x5673_7450; // 'VstP'

// Plugin flags (AEffect.flags).
pub const EFF_FLAGS_HAS_EDITOR: i32 = 1;
pub const EFF_FLAGS_CAN_REPLACING: i32 = 1 << 4;
pub const EFF_FLAGS_PROGRAM_CHUNKS: i32 = 1 << 5;
pub const EFF_FLAGS_IS_SYNTH: i32 = 1 << 8;
pub const EFF_FLAGS_CAN_DOUBLE_REPLACING: i32 = 1 << 12;

// Host -> plugin opcodes (AEffect.dispatcher).
pub const EFF_OPEN: i32 = 0;
pub const EFF_CLOSE: i32 = 1;
pub const EFF_SET_PROGRAM: i32 = 6;
pub const EFF_GET_PARAM_NAME: i32 = 8;
pub const EFF_SET_SAMPLE_RATE: i32 = 10;
pub const EFF_SET_BLOCK_SIZE: i32 = 11;
pub const EFF_MAINS_CHANGED: i32 = 12;
pub const EFF_EDIT_GET_RECT: i32 = 13;
pub const EFF_EDIT_OPEN: i32 = 14;
pub const EFF_EDIT_CLOSE: i32 = 15;
pub const EFF_EDIT_IDLE: i32 = 19;
pub const EFF_GET_CHUNK: i32 = 23;
pub const EFF_SET_CHUNK: i32 = 24;
pub const EFF_CAN_BE_AUTOMATED: i32 = 26;
pub const EFF_GET_PROGRAM_NAME_INDEXED: i32 = 29;
// Pin properties: values verified against yabridge's public vst24.h
// transcription (`constexpr int effGetInputProperties = 33`) and the
// verbatim vst2sdk aeffectx.h copy (AEffectOpcodes 31 connectOutput →
// 33 getInputProperties → 34 getOutputProperties → 35 getPlugCategory,
// consistent with the surrounding opcodes above).
pub const EFF_GET_INPUT_PROPERTIES: i32 = 33;
pub const EFF_GET_OUTPUT_PROPERTIES: i32 = 34;
pub const EFF_GET_PLUG_CATEGORY: i32 = 35;
pub const EFF_GET_EFFECT_NAME: i32 = 45;
pub const EFF_GET_VENDOR_STRING: i32 = 47;
pub const EFF_GET_PRODUCT_STRING: i32 = 48;
pub const EFF_GET_VENDOR_VERSION: i32 = 49;
pub const EFF_START_PROCESS: i32 = 71;
pub const EFF_STOP_PROCESS: i32 = 72;

// Plugin -> host opcodes (audioMaster callback).
pub const AUDIO_MASTER_AUTOMATE: i32 = 0;
pub const AUDIO_MASTER_VERSION: i32 = 1;
pub const AUDIO_MASTER_CURRENT_ID: i32 = 2;
pub const AUDIO_MASTER_IDLE: i32 = 3;
pub const AUDIO_MASTER_SIZE_WINDOW: i32 = 15;
pub const AUDIO_MASTER_GET_SAMPLE_RATE: i32 = 16;
pub const AUDIO_MASTER_GET_BLOCK_SIZE: i32 = 17;
pub const AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL: i32 = 23;
pub const AUDIO_MASTER_CAN_DO: i32 = 37;
pub const AUDIO_MASTER_UPDATE_DISPLAY: i32 = 41;
pub const AUDIO_MASTER_BEGIN_EDIT: i32 = 42;
pub const AUDIO_MASTER_END_EDIT: i32 = 43;

pub const HOST_VST_VERSION: isize = 2400;
pub const PROCESS_LEVEL_REALTIME: isize = 2;

/// Host callback passed to the plugin entry point.
pub type HostCallbackProc = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

/// Plugin dispatcher (host -> plugin control calls).
pub type DispatcherProc = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

pub type ProcessProc = unsafe extern "C" fn(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    sample_frames: i32,
);

pub type SetParameterProc = unsafe extern "C" fn(effect: *mut AEffect, index: i32, parameter: f32);

pub type GetParameterProc = unsafe extern "C" fn(effect: *mut AEffect, index: i32) -> f32;

/// `VSTPluginMain` entry point; the legacy name is `main`.
pub type PluginMain = unsafe extern "C" fn(callback: HostCallbackProc) -> *mut AEffect;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ERect {
    pub top: i16,
    pub left: i16,
    pub bottom: i16,
    pub right: i16,
}

/// VST 2.4 `AEffect` structure, field order and types matching aeffectx.h.
#[repr(C)]
pub struct AEffect {
    pub magic: i32,
    pub dispatcher: DispatcherProc,
    /// Deprecated accumulate mode; never called by this host.
    pub process: ProcessProc,
    pub set_parameter: SetParameterProc,
    pub get_parameter: GetParameterProc,
    pub num_programs: i32,
    pub num_params: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub flags: i32,
    /// Host-reserved; this host stores a pointer to its per-instance
    /// context here so the audioMaster callback can find it.
    pub reserved1: isize,
    pub reserved2: isize,
    pub initial_delay: i32,
    pub real_qualities: i32,
    pub off_qualities: i32,
    pub io_ratio: f32,
    pub object: *mut c_void,
    pub user: *mut c_void,
    pub unique_id: i32,
    pub version: i32,
    /// Mandatory in VST 2.4; `Option` keeps the null check cheap and safe.
    pub process_replacing: Option<ProcessProc>,
    pub process_replacing_f64: Option<
        unsafe extern "C" fn(
            effect: *mut AEffect,
            inputs: *const *const f64,
            outputs: *mut *mut f64,
            sample_frames: i32,
        ),
    >,
    pub future: [u8; 56],
}

// Pin flags (VstPinProperties.flags), aeffectx.h `VstPinPropertiesFlags`,
// transcribed from the verbatim vst2sdk copy
// (github.com/RomanKubiak/ctrlr, Source/Misc/vst2sdk/pluginterfaces/vst2.x/
// aeffectx.h).
pub const VST_PIN_IS_ACTIVE: i32 = 1 << 0;
pub const VST_PIN_IS_STEREO: i32 = 1 << 1;

/// VST 2.4 pin properties (`VstPinProperties` in aeffectx.h). The official
/// SDK is no longer distributed; layout transcribed from the verbatim
/// vst2sdk copy (github.com/RomanKubiak/ctrlr,
/// Source/Misc/vst2sdk/pluginterfaces/vst2.x/aeffectx.h: `label[64]`,
/// `flags`, `arrangementType`, `shortLabel[8]`, `future[48]` with
/// kVstMaxLabelLen = 64, kVstMaxShortLabelLen = 8).
#[repr(C)]
pub struct VstPinProperties {
    /// Pin label, fixed-size and null-terminated.
    pub label: [c_char; 64],
    /// `VST_PIN_*` flags.
    pub flags: i32,
    /// `VstSpeakerArrangementType`; valid when the plugin sets the header's
    /// kVstPinUseSpeaker flag (not transcribed here — unused by this host).
    pub arrangement_type: i32,
    /// Short label, fixed-size and null-terminated.
    pub short_label: [c_char; 8],
    pub future: [u8; 48],
}

// Layout pin: aeffectx.h fixes VstPinProperties at 64 + 4 + 4 + 8 + 48 =
// 128 bytes; any drift would corrupt every real plugin's pin query, so the
// size is checked at compile time as well as in the test below.
const _: () = assert!(std::mem::size_of::<VstPinProperties>() == 128);

#[cfg(test)]
mod tests {
    use super::*;

    /// Field offsets and total size of `VstPinProperties` per aeffectx.h,
    /// same rationale as the vst3 vtable slot assertions: a layout drift
    /// shifts every real plugin's pin answer into the wrong fields while
    /// fixtures without pin properties stay green.
    #[test]
    fn pin_properties_layout_matches_aeffectx_header() {
        assert_eq!(std::mem::size_of::<VstPinProperties>(), 128);
        assert_eq!(std::mem::offset_of!(VstPinProperties, flags), 64);
        assert_eq!(std::mem::offset_of!(VstPinProperties, arrangement_type), 68);
        assert_eq!(std::mem::offset_of!(VstPinProperties, short_label), 72);
        assert_eq!(std::mem::offset_of!(VstPinProperties, future), 80);
    }
}
