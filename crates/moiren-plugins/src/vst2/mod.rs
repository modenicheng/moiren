//! VST2 backend. One module hosts one effect; the entry point is
//! `VSTPluginMain` (legacy `main`). The host callback answers only the
//! opcodes plugins need to initialize: version, sample rate, block size,
//! process level. Parameter automation is applied at block starts through
//! `setParameter` on the audio thread, the classic host pattern.

use std::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use rtrb::{Consumer, Producer, RingBuffer};

pub mod abi;
pub mod pins;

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

const VST2_PARAMS_MAGIC: &[u8; 4] = b"MVS2";

/// Per-instance host context; `AEffect.reserved1` points here from before
/// `effOpen` until after `effClose`, so the audioMaster callback can resolve
/// host answers for this effect.
struct HostContext {
    sample_rate: isize,
    max_block_frames: isize,
    dirty: Arc<AtomicBool>,
    ui_to_rt: Mutex<Option<Producer<PluginParamEvent>>>,
    callbacks: Mutex<Option<Arc<dyn EditorHostCallbacks>>>,
}

unsafe extern "C" fn audio_master(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize {
    let context = |effect: *mut AEffect| -> Option<&'static HostContext> {
        if effect.is_null() {
            return None;
        }
        // SAFETY: reserved1 is set by this host to a live HostContext box
        // before effOpen and cleared only after effClose has returned.
        let raw = unsafe { (*effect).reserved1 } as *const HostContext;
        (!raw.is_null()).then(|| unsafe { &*raw })
    };
    match opcode {
        AUDIO_MASTER_VERSION => HOST_VST_VERSION,
        AUDIO_MASTER_CURRENT_ID => 0,
        AUDIO_MASTER_GET_SAMPLE_RATE => context(effect).map(|ctx| ctx.sample_rate).unwrap_or(0),
        AUDIO_MASTER_GET_BLOCK_SIZE => context(effect).map(|ctx| ctx.max_block_frames).unwrap_or(0),
        AUDIO_MASTER_GET_CURRENT_PROCESS_LEVEL => PROCESS_LEVEL_REALTIME,
        AUDIO_MASTER_AUTOMATE => {
            if let Some(ctx) = context(effect) {
                if let Ok(mut tx) = ctx.ui_to_rt.try_lock()
                    && let Some(tx) = tx.as_mut()
                {
                    let _ = tx.push(PluginParamEvent {
                        parameter: index.max(0) as u32,
                        value: f64::from(opt),
                    });
                }
                ctx.dirty.store(true, Ordering::Release);
                if let Ok(cb) = ctx.callbacks.try_lock()
                    && let Some(cb) = cb.as_ref()
                {
                    cb.mark_dirty();
                }
            }
            1
        }
        AUDIO_MASTER_SIZE_WINDOW => {
            let Some(ctx) = context(effect) else {
                return 0;
            };
            let cb = ctx
                .callbacks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            isize::from(cb.is_some_and(|cb| {
                cb.request_resize(EditorSize {
                    width: index.max(1) as u32,
                    height: value.max(1) as u32,
                })
            }))
        }
        AUDIO_MASTER_CAN_DO => {
            if ptr.is_null() {
                return 0;
            }
            // SAFETY: VST2 passes a nul-terminated capability string in `ptr`.
            let cap = unsafe { CStr::from_ptr(ptr.cast::<c_char>()) }.to_bytes();
            isize::from(cap == b"sizeWindow")
        }
        AUDIO_MASTER_IDLE
        | AUDIO_MASTER_UPDATE_DISPLAY
        | AUDIO_MASTER_BEGIN_EDIT
        | AUDIO_MASTER_END_EDIT => 0,
        _ => 0,
    }
}

fn string_from_cbuf(buffer: &[u8]) -> String {
    CStr::from_bytes_until_nul(buffer)
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn vst2_category_tag(category: isize) -> Option<&'static str> {
    match category {
        1 => Some("Effect"),
        2 => Some("Instrument"),
        3 => Some("Analyzer"),
        4 => Some("Mastering"),
        5 => Some("Spatial"),
        6 => Some("Reverb"),
        7 => Some("Surround"),
        8 => Some("Restoration"),
        11 => Some("Generator"),
        _ => None,
    }
}

/// Loaded module plus its resolved entry point.
struct Vst2Module {
    _module: Arc<SharedModule>,
    entry: PluginMain,
}

fn load_module(path: &Path) -> Result<Vst2Module, PluginError> {
    let module = acquire_module(path, |_| Ok(None))?;
    let resolve = |name: &[u8]| -> Option<PluginMain> {
        // SAFETY: the symbol value is copied out; the module handle keeps
        // the library mapped for as long as Vst2Module exists.
        unsafe { module.library.get::<PluginMain>(name) }
            .ok()
            .map(|symbol| *symbol)
    };
    let entry = resolve(b"VSTPluginMain\0").or_else(|| resolve(b"main\0"));
    let Some(entry) = entry else {
        return Err(PluginError::Entry(
            "VSTPluginMain (or legacy main) symbol missing".into(),
        ));
    };
    Ok(Vst2Module {
        _module: module,
        entry,
    })
}

/// Everything learned from one opened effect, before activation.
struct OpenedEffect {
    descriptor: PluginDescriptor,
    /// Raw declared input count; `descriptor.input_channels` is the main
    /// width (the first `num_outputs` inputs), not this.
    num_inputs: u32,
    parameters: Vec<PluginParameterSpec>,
    effect: *mut AEffect,
    context: *mut HostContext,
    module: Arc<SharedModule>,
    has_chunks: bool,
}

// The effect object and its module are used from whichever thread drives
// audio; the VST2 contract allows single-threaded use on any thread, and
// every pointer here belongs to the effect's module, outliving this struct.
unsafe impl Send for OpenedEffect {}

/// Open the effect and collect its properties. `effOpen` through property
/// reads; no activation. `effect` is live and must be closed by the caller.
unsafe fn open_effect(
    module: Vst2Module,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<OpenedEffect, PluginError> {
    // SAFETY: the module handle keeps the entry point mapped; the effect is
    // created by our call and cleaned up by close_effect on every path.
    let shared = Arc::clone(&module._module);
    let effect = unsafe { (module.entry)(audio_master) };
    if effect.is_null() {
        return Err(PluginError::Init("VSTPluginMain returned null".into()));
    }
    // SAFETY: the effect exists; reading its header fields is the contract.
    if unsafe { (*effect).magic } != VST_MAGIC {
        // The object is plugin-allocated and untrustworthy past its magic
        // word; calling effClose on garbage could crash the process, so the
        // pointer leaks instead (rare: non-VST module or corrupt entry).
        return Err(PluginError::Entry("AEffect magic is not 'VstP'".into()));
    }
    let dirty = Arc::new(AtomicBool::new(false));
    let context = Box::into_raw(Box::new(HostContext {
        sample_rate: sample_rate as isize,
        max_block_frames: max_block_frames.max(1) as isize,
        dirty,
        ui_to_rt: Mutex::new(None),
        callbacks: Mutex::new(None),
    }));
    // SAFETY: reserved1 is host-owned storage; the box lives until Drop.
    unsafe { (*effect).reserved1 = context as isize };

    let dispatcher = |opcode: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32| -> isize {
        // SAFETY: the effect is open and this backend only dispatches
        // documented control opcodes control-side.
        unsafe { ((*effect).dispatcher)(effect, opcode, index, value, ptr, opt) }
    };
    dispatcher(EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
    dispatcher(
        EFF_SET_SAMPLE_RATE,
        0,
        0,
        std::ptr::null_mut(),
        sample_rate as f32,
    );
    dispatcher(
        EFF_SET_BLOCK_SIZE,
        0,
        max_block_frames.max(1) as isize,
        std::ptr::null_mut(),
        0.0,
    );

    // Header facts (inputs/outputs/latency) are readable once the effect is
    // open; the host keeps a copy because close frees the object.
    let (num_inputs, num_outputs, flags, unique_id) = unsafe {
        (
            (*effect).num_inputs.max(0) as u32,
            (*effect).num_outputs.max(0) as u32,
            (*effect).flags,
            (*effect).unique_id,
        )
    };
    if flags & EFF_FLAGS_CAN_REPLACING == 0 {
        // SAFETY: open but unusable; unwind before returning.
        unsafe { close_effect(effect, context) };
        return Err(PluginError::Init(
            "plugin does not implement processReplacing (VST 2.4 requirement)".into(),
        ));
    }

    // Parameters hold their defaults right after open, before any host set.
    let num_params = unsafe { (*effect).num_params }.clamp(0, 4096);
    let mut parameters = Vec::with_capacity(num_params as usize);
    for index in 0..num_params {
        let mut name = [0u8; 64];
        // The name buffer is 64 writable bytes; the dispatcher writes at
        // most kVstMaxParamStrLen bytes.
        dispatcher(EFF_GET_PARAM_NAME, index, 0, name.as_mut_ptr().cast(), 0.0);
        let name = string_from_cbuf(&name);
        let default = unsafe { ((*effect).get_parameter)(effect, index) } as f64;
        let automatable = {
            // Control-side opcode on the open effect; the answer is a
            // boolean where 1 means automatable.
            let answer = dispatcher(EFF_CAN_BE_AUTOMATED, index, 0, std::ptr::null_mut(), 0.0);
            answer == 1
        };
        parameters.push(PluginParameterSpec {
            id: index as u32,
            name,
            // VST2 automation values are normalized 0..1 floats.
            min: 0.0,
            max: 1.0,
            default: default.clamp(0.0, 1.0),
            automatable,
            stepped: false,
        });
    }

    let mut string_buffer = [0u8; 64];
    let read_string = |opcode: i32, buffer: &mut [u8; 64]| -> String {
        // The buffer is writable memory of kVstMax*StrLen capacity.
        dispatcher(opcode, 0, 0, buffer.as_mut_ptr().cast(), 0.0);
        string_from_cbuf(buffer)
    };
    let name = read_string(EFF_GET_EFFECT_NAME, &mut string_buffer);
    string_buffer.fill(0);
    let vendor = read_string(EFF_GET_VENDOR_STRING, &mut string_buffer);
    let version = dispatcher(EFF_GET_VENDOR_VERSION, 0, 0, std::ptr::null_mut(), 0.0);
    let category = dispatcher(EFF_GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0);
    let categories = vst2_category_tag(category)
        .map(|tag| vec![tag.to_owned()])
        .unwrap_or_default();
    // Main-pair ruling (design 27 §4.2.5): the main input is the first
    // `num_outputs` inputs so the main pair stays equal-width. A plugin
    // with fewer inputs keeps its raw count — the instantiate gate still
    // rejects it, and a synth's scanned descriptor must not grow fake main
    // inputs. The inputs beyond the main width group into descriptor buses;
    // VST2 declares no extra outputs, so that list stays empty.
    let main_width = num_inputs.min(num_outputs);
    // The pin layout is read exactly as the plugin ships it and never
    // renegotiated: this host does not send `effSetSpeakerArrangement`,
    // so a plugin that only switches its pin layout on that opcode is
    // outside this campaign's support scope (design 27 §4.2.5).
    let buses = if num_inputs > num_outputs {
        // SAFETY: the effect is open; the pin-properties opcodes are
        // documented pre-activation control calls.
        let pins =
            unsafe { pins::query_pins(effect, num_inputs as i32, EFF_GET_INPUT_PROPERTIES, "in") };
        PluginBusLayout {
            aux_inputs: pins::split_extra_inputs(&pins[num_outputs as usize..], num_outputs),
            aux_outputs: Vec::new(),
        }
    } else {
        PluginBusLayout::default()
    };
    let descriptor = PluginDescriptor {
        format: PluginFormat::Vst2,
        // Placeholder; callers overwrite it before the descriptor escapes.
        path: Path::new("").to_path_buf(),
        id: format!("{unique_id:08X}"),
        name,
        vendor,
        version: format!(
            "{}.{}.{}.{}",
            (version >> 16) & 0xff,
            (version >> 12) & 0xf,
            (version >> 8) & 0xf,
            version & 0xff
        ),
        input_channels: main_width,
        output_channels: num_outputs,
        is_synth: flags & EFF_FLAGS_IS_SYNTH != 0,
        has_editor: flags & EFF_FLAGS_HAS_EDITOR != 0,
        categories,
        buses,
    };

    Ok(OpenedEffect {
        descriptor,
        num_inputs,
        parameters,
        effect,
        context,
        module: shared,
        has_chunks: flags & EFF_FLAGS_PROGRAM_CHUNKS != 0,
    })
}

/// Close an effect whose open sequence failed before any state was built.
/// SAFETY: `effect` was returned by VSTPluginMain and must not be reused.
unsafe fn close_bare_effect(effect: *mut AEffect) {
    // SAFETY: effClose is the release call for a non-null effect.
    unsafe { ((*effect).dispatcher)(effect, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0) };
}

/// Close an effect whose HostContext was attached, releasing both.
/// SAFETY: `context` must not be reused after this call.
unsafe fn close_effect(effect: *mut AEffect, context: *mut HostContext) {
    // SAFETY: the effect is open (or at minimum created with valid magic);
    // the context stays live through the close call, matching audio_master.
    unsafe {
        close_bare_effect(effect);
        drop(Box::from_raw(context));
    }
}

struct Vst2Core {
    effect: *mut AEffect,
    context: *mut HostContext,
    /// Keeps the library mapped through teardown; never dereferenced.
    _module: Arc<SharedModule>,
}

unsafe impl Send for Vst2Core {}
unsafe impl Sync for Vst2Core {}

impl Drop for Vst2Core {
    fn drop(&mut self) {
        // SAFETY: symmetric teardown of the activated effect after both audio
        // and controller consumers have joined; context outlives EFF_CLOSE.
        unsafe {
            ((*self.effect).dispatcher)(
                self.effect,
                EFF_STOP_PROCESS,
                0,
                0,
                std::ptr::null_mut(),
                0.0,
            );
            ((*self.effect).dispatcher)(
                self.effect,
                EFF_MAINS_CHANGED,
                0,
                0,
                std::ptr::null_mut(),
                0.0,
            );
            ((*self.effect).dispatcher)(self.effect, EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            drop(Box::from_raw(self.context));
        }
    }
}

pub(crate) struct Vst2Audio {
    descriptor: PluginDescriptor,
    core: Arc<Vst2Core>,
    latency: u32,
    /// One slot per declared input pin: the main width first, then every
    /// extra channel. Extra slots point at `zero_plane` rows unless the
    /// per-call aux routing overwrites them.
    input_ptrs: Box<[*const f32]>,
    output_ptrs: Box<[*mut f32]>,
    /// Read-only zero plane covering every extra input channel, one
    /// `plane_frames`-sample row per channel; allocated at instantiation
    /// and never written (design 27 §4.2.5).
    zero_plane: Box<[f32]>,
    ui_to_rt: Consumer<PluginParamEvent>,
}

// Same single-thread-at-a-time RT audio contract as ClapAudio.
unsafe impl Send for Vst2Audio {}

pub(crate) struct Vst2Controller {
    descriptor: PluginDescriptor,
    parameters: Vec<PluginParameterSpec>,
    core: Arc<Vst2Core>,
    has_chunks: bool,
    editor_open: bool,
    _not_send: PhantomData<*const ()>,
}

pub(crate) fn instantiate(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<SplitPluginInstance<Vst2Audio, Vst2Controller>, PluginError> {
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
) -> Result<(Vst2Audio, Vst2Controller), PluginError> {
    let module = load_module(&source.path)?;
    // SAFETY: the returned effect is fully owned by this function's scope;
    // every failure path below closes it via close_effect.
    let mut opened = unsafe { open_effect(module, sample_rate, max_block_frames)? };
    // Main-pair gate (design 27 §4.2.5): the main pair is the first
    // `num_outputs` inputs against `num_outputs`, so a wider declared input
    // count hosts with its surplus as extra input buses. Fewer inputs than
    // outputs — synths included — and output-free plugins keep today's
    // rejection, reported with the raw declared counts.
    let (num_inputs, num_outputs) = (opened.num_inputs, opened.descriptor.output_channels);
    if num_outputs == 0 || num_inputs < num_outputs {
        // SAFETY: opened effect with an attached context.
        unsafe { close_effect(opened.effect, opened.context) };
        return Err(PluginError::NoAudioPorts {
            input: num_inputs,
            output: num_outputs,
        });
    }
    let channels = num_outputs as usize;
    let dispatcher = |opcode: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32| -> isize {
        // SAFETY: the open effect only receives documented control
        // opcodes on the control side here.
        unsafe { ((*opened.effect).dispatcher)(opened.effect, opcode, index, value, ptr, opt) }
    };
    // Activation sequence per the 2.4 hosting contract.
    dispatcher(EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
    dispatcher(EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
    // Latency is meaningful in the resumed state.
    // SAFETY: header field of the live effect.
    let latency = unsafe { (*opened.effect).initial_delay }.max(0) as u32;
    opened.descriptor.path = source.path.clone();

    let (ui_to_rt_tx, ui_to_rt_rx) = RingBuffer::new(256);
    // SAFETY: `opened.context` is live until `Vst2Core::drop`.
    unsafe {
        *(*opened.context)
            .ui_to_rt
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(ui_to_rt_tx);
    }

    // RT plumbing, all allocated here and never on the audio path. The
    // input pointer table spans the effect's full declared `numInputs` —
    // the VST2 process contract carries one pointer per pin — with the main
    // width first. Every extra slot is born pointing at its row of a
    // never-written zero plane, so channels no declared bus covers, and
    // every bus before its first per-call refresh, feed the plugin real
    // zeros; VST2 has no silence flags, which makes those zeros the only
    // silence guarantee an unconnected sidechain gets.
    let total_inputs = num_inputs as usize;
    let plane_frames = max_block_frames.max(1) as usize;
    let extra_channels = total_inputs - channels;
    let mut input_ptrs = vec![std::ptr::null(); total_inputs].into_boxed_slice();
    let output_ptrs = vec![std::ptr::null_mut(); channels].into_boxed_slice();
    let zero_plane = vec![0.0f32; extra_channels * plane_frames].into_boxed_slice();
    {
        // SAFETY: the plane holds exactly `extra_channels` rows of
        // `plane_frames` samples and the slots index those rows in order.
        let plane = zero_plane.as_ptr();
        for (row, slot) in input_ptrs[channels..].iter_mut().enumerate() {
            *slot = unsafe { plane.add(row * plane_frames) };
        }
    }

    let core = Arc::new(Vst2Core {
        effect: opened.effect,
        context: opened.context,
        _module: opened.module,
    });

    Ok((
        Vst2Audio {
            descriptor: opened.descriptor.clone(),
            core: Arc::clone(&core),
            latency,
            input_ptrs,
            output_ptrs,
            zero_plane,
            ui_to_rt: ui_to_rt_rx,
        },
        Vst2Controller {
            descriptor: opened.descriptor,
            parameters: opened.parameters,
            core,
            has_chunks: opened.has_chunks,
            editor_open: false,
            _not_send: PhantomData,
        },
    ))
}

impl Vst2Controller {
    fn refresh_parameters(&mut self) {
        for (index, parameter) in self.parameters.iter_mut().enumerate() {
            // SAFETY: control-side value read on the live effect; the index
            // is within the table the constructor collected.
            let value =
                unsafe { ((*self.core.effect).get_parameter)(self.core.effect, index as i32) };
            parameter.default = f64::from(value).clamp(0.0, 1.0);
        }
    }

    fn collect_preset_names(&self) -> Vec<String> {
        let count = unsafe { (*self.core.effect).num_programs }.clamp(0, 4096);
        let mut names = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut buffer = [0u8; 64];
            unsafe {
                ((*self.core.effect).dispatcher)(
                    self.core.effect,
                    EFF_GET_PROGRAM_NAME_INDEXED,
                    index,
                    0,
                    buffer.as_mut_ptr().cast(),
                    0.0,
                );
            }
            let name = string_from_cbuf(&buffer);
            names.push(if name.is_empty() {
                format!("Program {}", index + 1)
            } else {
                name
            });
        }
        names
    }

    fn with_suspended_renderer(
        &mut self,
        run: impl FnOnce(&Self) -> Result<(), PluginError>,
    ) -> Result<(), PluginError> {
        unsafe {
            ((*self.core.effect).dispatcher)(
                self.core.effect,
                EFF_STOP_PROCESS,
                0,
                0,
                std::ptr::null_mut(),
                0.0,
            );
            ((*self.core.effect).dispatcher)(
                self.core.effect,
                EFF_MAINS_CHANGED,
                0,
                0,
                std::ptr::null_mut(),
                0.0,
            );
        }
        let outcome = run(self);
        unsafe {
            ((*self.core.effect).dispatcher)(
                self.core.effect,
                EFF_MAINS_CHANGED,
                0,
                1,
                std::ptr::null_mut(),
                0.0,
            );
            ((*self.core.effect).dispatcher)(
                self.core.effect,
                EFF_START_PROCESS,
                0,
                0,
                std::ptr::null_mut(),
                0.0,
            );
        }
        outcome
    }
}

impl PluginInstance for Vst2Audio {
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
        let main_channels = self.descriptor.input_channels as usize;
        debug_assert_eq!(inputs.len(), main_channels);
        debug_assert_eq!(outputs.len(), self.descriptor.output_channels as usize);
        let frames = outputs.first().map_or(0, |c| c.len());
        while let Ok(event) = self.ui_to_rt.pop() {
            unsafe {
                ((*self.core.effect).set_parameter)(
                    self.core.effect,
                    event.parameter as i32,
                    event.value as f32,
                )
            };
        }
        for event in events {
            unsafe {
                ((*self.core.effect).set_parameter)(
                    self.core.effect,
                    event.parameter as i32,
                    event.value as f32,
                )
            };
        }
        // Main bus: the first `input_channels` pins, exactly as before the
        // extra-input split.
        for (slot, channel) in self.input_ptrs.iter_mut().take(main_channels).zip(inputs) {
            *slot = channel.as_ptr();
        }
        for (slot, channel) in self.output_ptrs.iter_mut().zip(outputs.iter_mut()) {
            *slot = channel.as_mut_ptr();
        }
        // Extra input buses (design 27 §4.2.5): the table spans the effect's
        // full `numInputs`, so every extra pin needs a live pointer. A
        // connected, width-matching `aux_inputs` entry feeds the caller's
        // slices; any other bus — unconnected, missing (the engine passes
        // `aux_inputs: &[]` until S4b wires the routing), or mismatched —
        // is served from the zero plane allocated at instantiation, because
        // the caller's slices cannot be trusted to be zero.
        let extra_channels = self.input_ptrs.len().saturating_sub(main_channels);
        let plane_frames = self
            .zero_plane
            .len()
            .checked_div(extra_channels)
            .unwrap_or(0);
        for (slot_number, bus) in self.descriptor.buses.aux_inputs.iter().enumerate() {
            let first = bus.index as usize;
            let channels = bus.channels as usize;
            if let Some(aux) = aux_inputs.get(slot_number) {
                debug_assert!(
                    !aux.connected || aux.channels.len() == channels,
                    "connected aux inputs arrive channel-adapted to the declared width"
                );
            }
            // Discovery derived these buses over the same open effect the
            // table was sized from, but a misreporting plugin must not
            // panic the audio thread: skip a bus whose channel range does
            // not sit inside the table beyond the main width — its slots
            // keep the zero-plane pointers stamped at instantiation.
            let slots = if first >= main_channels {
                first
                    .checked_add(channels)
                    .and_then(|last| self.input_ptrs.get_mut(first..last))
            } else {
                None
            };
            let Some(slots) = slots else {
                continue;
            };
            match aux_inputs
                .get(slot_number)
                .filter(|aux| aux.connected && aux.channels.len() == channels)
            {
                Some(aux) => {
                    for (slot, source) in slots.iter_mut().zip(aux.channels) {
                        *slot = source.as_ptr();
                    }
                }
                None => {
                    debug_assert!(
                        frames <= plane_frames,
                        "block length must not exceed the zero plane's per-row capacity"
                    );
                    for (offset, slot) in slots.iter_mut().enumerate() {
                        let row = first + offset - main_channels;
                        // SAFETY: the plane holds one row of `plane_frames`
                        // samples per extra channel and is never written.
                        *slot = unsafe { self.zero_plane.as_ptr().add(row * plane_frames) };
                    }
                }
            }
        }
        let Some(process) = (unsafe { (*self.core.effect).process_replacing }) else {
            return Err(PluginProcessError::Vst2MissingProcess);
        };
        unsafe {
            process(
                self.core.effect,
                self.input_ptrs.as_ptr(),
                self.output_ptrs.as_mut_ptr(),
                frames as i32,
            );
        }
        Ok(())
    }
}

impl Drop for Vst2Controller {
    fn drop(&mut self) {
        self.close_editor();
    }
}

impl PluginController for Vst2Controller {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        &self.parameters
    }

    fn has_editor(&self) -> bool {
        self.descriptor.has_editor
    }

    fn is_editor_open(&self) -> bool {
        self.editor_open
    }

    fn open_editor(
        &mut self,
        parent: RawWindowHandle,
        _scale: f32,
        callbacks: Arc<dyn EditorHostCallbacks>,
    ) -> Result<EditorSize, PluginError> {
        if !self.has_editor() {
            return Err(PluginError::Init("VST2 effect has no editor".into()));
        }
        if self.editor_open {
            self.close_editor();
        }
        unsafe {
            *(*self.core.context)
                .callbacks
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(callbacks);
        }
        let result = guarded(&self.descriptor.path.clone(), "vst2 edit open", || unsafe {
            let mut rect_ptr: *mut ERect = std::ptr::null_mut();
            ((*self.core.effect).dispatcher)(
                self.core.effect,
                EFF_EDIT_GET_RECT,
                0,
                0,
                std::ptr::from_mut(&mut rect_ptr).cast(),
                0.0,
            );
            ((*self.core.effect).dispatcher)(self.core.effect, EFF_EDIT_OPEN, 0, 0, parent.0, 0.0);
            if rect_ptr.is_null() {
                ((*self.core.effect).dispatcher)(
                    self.core.effect,
                    EFF_EDIT_GET_RECT,
                    0,
                    0,
                    std::ptr::from_mut(&mut rect_ptr).cast(),
                    0.0,
                );
            }
            self.editor_open = true;
            if rect_ptr.is_null() {
                EditorSize {
                    width: 640,
                    height: 480,
                }
            } else {
                let rect = *rect_ptr;
                EditorSize {
                    width: i32::from(rect.right - rect.left).max(100) as u32,
                    height: i32::from(rect.bottom - rect.top).max(80) as u32,
                }
            }
        });
        if result.is_err() {
            self.close_editor();
        }
        result
    }

    fn close_editor(&mut self) {
        if self.editor_open {
            let effect = self.core.effect;
            let _ = guarded(&self.descriptor.path, "vst2 edit close", || unsafe {
                ((*effect).dispatcher)(effect, EFF_EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            });
            self.editor_open = false;
        }
        unsafe {
            *(*self.core.context)
                .callbacks
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
        }
    }

    fn set_editor_scale(&mut self, _scale: f32) -> Result<Option<EditorSize>, PluginError> {
        Ok(None)
    }

    fn resize_editor(&mut self, size: EditorSize) -> Result<EditorSize, PluginError> {
        Ok(size)
    }

    fn idle(&mut self) {
        if self.editor_open {
            let effect = self.core.effect;
            let _ = guarded(&self.descriptor.path, "vst2 edit idle", || unsafe {
                ((*effect).dispatcher)(effect, EFF_EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
            });
        }
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        if state.is_empty() {
            return Ok(());
        }
        if !self.has_chunks {
            if state.len() < 8 || &state[..4] != VST2_PARAMS_MAGIC {
                return Err(PluginError::State(
                    "invalid VST2 parameter state blob".into(),
                ));
            }
            let count = u32::from_le_bytes(state[4..8].try_into().expect("4 bytes")) as usize;
            if state.len() != 8 + count * 8 {
                return Err(PluginError::State(
                    "VST2 parameter state length mismatch".into(),
                ));
            }
            let outcome = guarded(&self.descriptor.path.clone(), "vst2 param load", || {
                let effect = self.core.effect;
                let num_params = unsafe { (*effect).num_params }.max(0) as u32;
                for index in 0..count {
                    let offset = 8 + index * 8;
                    let param_id =
                        u32::from_le_bytes(state[offset..offset + 4].try_into().expect("4 bytes"));
                    let value = f32::from_le_bytes(
                        state[offset + 4..offset + 8].try_into().expect("4 bytes"),
                    );
                    if !value.is_finite() {
                        return Err(PluginError::State(
                            "VST2 parameter state contains non-finite value".into(),
                        ));
                    }
                    if param_id < num_params {
                        let clamped = value.clamp(0.0, 1.0);
                        unsafe { ((*effect).set_parameter)(effect, param_id as i32, clamped) };
                    }
                }
                Ok(())
            })
            .and_then(|outcome| outcome);
            if outcome.is_ok() {
                self.refresh_parameters();
            }
            return outcome;
        }
        let outcome = guarded(&self.descriptor.path.clone(), "vst2 chunk load", || {
            self.with_suspended_renderer(|controller| {
                unsafe {
                    ((*controller.core.effect).dispatcher)(
                        controller.core.effect,
                        EFF_SET_CHUNK,
                        0,
                        state.len() as isize,
                        state.as_ptr() as *mut c_void,
                        0.0,
                    )
                };
                Ok(())
            })
        })
        .and_then(|outcome| outcome);
        if outcome.is_ok() {
            self.refresh_parameters();
        }
        outcome
    }

    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        guarded(&self.descriptor.path, "vst2 state save", || {
            if !self.has_chunks {
                if self.parameters.is_empty() {
                    return Ok(None);
                }
                let count = self.parameters.len() as u32;
                let mut bytes = Vec::with_capacity(8 + self.parameters.len() * 8);
                bytes.extend_from_slice(VST2_PARAMS_MAGIC);
                bytes.extend_from_slice(&count.to_le_bytes());
                for param in &self.parameters {
                    let value = unsafe {
                        ((*self.core.effect).get_parameter)(self.core.effect, param.id as i32)
                    };
                    bytes.extend_from_slice(&param.id.to_le_bytes());
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                return Ok(Some(bytes));
            }
            let mut data: *mut c_void = std::ptr::null_mut();
            let size = unsafe {
                ((*self.core.effect).dispatcher)(
                    self.core.effect,
                    EFF_GET_CHUNK,
                    0,
                    0,
                    std::ptr::from_mut(&mut data).cast(),
                    0.0,
                )
            };
            if size <= 0 || data.is_null() {
                return Ok(None);
            }
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
            Ok(Some(bytes.to_vec()))
        })
        .and_then(|outcome| outcome)
    }

    fn preset_names(&self) -> Vec<String> {
        guarded(&self.descriptor.path, "vst2 preset names", || {
            self.collect_preset_names()
        })
        .unwrap_or_default()
    }

    fn select_preset(&mut self, index: u32) -> Result<(), PluginError> {
        let programs = unsafe { (*self.core.effect).num_programs }.max(0) as u32;
        if index >= programs {
            return Err(PluginError::State(format!(
                "program {index} is outside the plugin's {programs} reported programs"
            )));
        }
        guarded(&self.descriptor.path.clone(), "vst2 preset select", || {
            unsafe {
                ((*self.core.effect).dispatcher)(
                    self.core.effect,
                    EFF_SET_PROGRAM,
                    0,
                    index as isize,
                    std::ptr::null_mut(),
                    0.0,
                );
            }
            self.refresh_parameters();
            Ok(())
        })
        .and_then(|outcome| outcome)
    }

    fn parameter_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        let num_params = unsafe { (*self.core.effect).num_params }.max(0) as u32;
        if id >= num_params {
            return Ok(None);
        }
        guarded(&self.descriptor.path, "vst2 getParameter", || unsafe {
            f64::from(((*self.core.effect).get_parameter)(
                self.core.effect,
                id as i32,
            ))
        })
        .map(Some)
    }

    fn take_state_dirty(&mut self) -> bool {
        unsafe { (*self.core.context).dirty.swap(false, Ordering::AcqRel) }
    }

    fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>) {
        self.close_editor();
        drop(audio);
    }
}

/// Probe a VST2 module: open, read properties, close. The descriptor's
/// channel counts are the main pair's widths (the first `numOutputs`
/// inputs, design 27 §4.2.5), with any extra inputs listed in `buses`.
pub(crate) fn scan_descriptor(path: &Path) -> Result<PluginDescriptor, PluginError> {
    let module = load_module(path)?;
    // SAFETY: the effect is closed below on both success and failure paths
    // (Drop of the error value is not involved; open_effect's internal
    // failures close themselves).
    let opened = unsafe { open_effect(module, 48000.0, 512)? };
    let mut descriptor = opened.descriptor;
    descriptor.path = path.to_path_buf();
    // SAFETY: symmetric close of a fully-opened, context-attached effect.
    unsafe { close_effect(opened.effect, opened.context) };
    Ok(descriptor)
}
