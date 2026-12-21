// Shared VST2 ABI skeleton for the test fixture cdylibs (audit
// 2026-12-21, 09-k6): the `AEffect` transcription, the host-callback
// type, and the legacy `process` stub both fixtures carried as private
// copies. Pasted in with `include!("common/abi_vst2.rs")` — at the top of
// the gain fixture's VST2 section, and inside the ducker fixture's
// `#[cfg(ducker_vst2)] mod vst2_entry`. Still an independent
// transcription, no moiren-plugins dependency.
//
// Fixture-provided items this file references: none (the fixture defines
// its own `VSTPluginMain`, dispatcher, and process callbacks).
//
// This file carries no `use` statements — a pure text paste needs the
// includer to have `c_void` in scope at the paste point.

#[repr(C)]
pub struct AEffect {
    magic: i32,
    dispatcher: unsafe extern "C" fn(
        effect: *mut AEffect,
        opcode: i32,
        index: i32,
        value: isize,
        ptr: *mut c_void,
        opt: f32,
    ) -> isize,
    process: unsafe extern "C" fn(*mut AEffect, *const *const f32, *mut *mut f32, i32),
    set_parameter: unsafe extern "C" fn(*mut AEffect, i32, f32),
    get_parameter: unsafe extern "C" fn(*mut AEffect, i32) -> f32,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    reserved1: isize,
    reserved2: isize,
    initial_delay: i32,
    real_qualities: i32,
    off_qualities: i32,
    io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing:
        Option<unsafe extern "C" fn(*mut AEffect, *const *const f32, *mut *mut f32, i32)>,
    process_replacing_f64: *const c_void,
    future: [u8; 56],
}

pub type Vst2HostCallback = unsafe extern "C" fn(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize;

unsafe extern "C" fn vst2_process_accum(
    _effect: *mut AEffect,
    _inputs: *const *const f32,
    _outputs: *mut *mut f32,
    _frames: i32,
) {
}
