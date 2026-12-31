//! CLAP module loading, instance lifecycle, realtime process path, and
//! control/state surface, split out of [`super`].

use std::{
    ffi::{CStr, CString, c_char},
    marker::PhantomData,
    os::raw::c_void,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use libloading::Library;
use rtrb::{Consumer, Producer, RingBuffer};

use super::{
    abi::*,
    host_objects::{
        ClapHostState, EventQueue, OutEventQueue, current_thread_tag, empty_events_get,
        empty_events_size, events_get, events_size, host_boxed, istream_read,
        noop_out_events_try_push, ostream_write, out_events_try_push,
    },
    ports,
};
use crate::{
    editor::{
        EditorHostCallbacks, EditorSize, PluginController, RawWindowHandle, SplitPluginInstance,
        SplitPluginPair,
    },
    guard::guarded,
    instance::{PluginInstance, PluginProcessAudio},
    module::{SharedModule, acquire_module},
    plumbing,
    spec::{
        PluginBusLayout, PluginDescriptor, PluginError, PluginFormat, PluginParamEvent,
        PluginParameterSpec, PluginProcessError,
    },
};

const CLAP_ENTRY_SYMBOL: &[u8] = b"clap_entry";

/// Module-level state shared by every instance of one CLAP file.
pub(super) struct ClapModule {
    _module: Arc<SharedModule>,
    pub(super) entry: &'static ClapEntry,
}

pub(super) fn load_module(path: &Path) -> Result<ClapModule, PluginError> {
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

struct UnwindGuard<'a> {
    _module: &'a ClapModule,
    plugin: *const ClapPlugin,
    host_state: *mut ClapHostState,
    armed: bool,
}

impl<'a> UnwindGuard<'a> {
    fn new(module: &'a ClapModule, host_state: *mut ClapHostState) -> Self {
        Self {
            _module: module,
            plugin: std::ptr::null(),
            host_state,
            armed: true,
        }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for UnwindGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        // SAFETY: the module is borrowed for the guard's lifetime; the plugin
        // and host state were acquired exactly once and are not owned by any
        // returned value on failure.
        unsafe {
            if !self.plugin.is_null() {
                ClapPlugin::destroy(self.plugin);
            }
            if !self.host_state.is_null() {
                drop(Box::from_raw(self.host_state));
            }
        }
    }
}

struct DiscoveredPortLayout {
    input_channels: u32,
    output_channels: u32,
    input_port_count: u32,
    output_port_count: u32,
    buses: PluginBusLayout,
}

struct ClapExtensions {
    params: Option<&'static ClapParams>,
    latency: Option<&'static ClapLatency>,
    state: Option<&'static ClapState>,
    gui: Option<&'static ClapPluginGui>,
    timer: Option<&'static ClapPluginTimerSupport>,
}

struct ClapRtPlumbing {
    input_ptrs: Box<[*mut f32]>,
    output_ptrs: Box<[*mut f32]>,
    input_buffers: Box<[ClapAudioBuffer]>,
    output_buffers: Box<[ClapAudioBuffer]>,
    aux_zero_planes: Box<[Box<[f32]>]>,
    output_zero_planes: Box<[Box<[f32]>]>,
    in_events: Box<EventQueue>,
    out_events: Box<OutEventQueue>,
    ui_to_rt_tx: Producer<PluginParamEvent>,
    ui_to_rt_rx: Consumer<PluginParamEvent>,
    rt_to_ui_rx: Consumer<PluginParamEvent>,
    dirty: Arc<AtomicBool>,
}

fn select_descriptor<'a>(
    module: &'a ClapModule,
    source: &PluginDescriptor,
) -> Result<(&'a ClapPluginFactory, OwnedDescriptor, CString), PluginError> {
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
    Ok((factory, owned, id))
}

fn create_plugin(
    factory: &ClapPluginFactory,
    id: &CString,
    host: &ClapHost,
    guard: &mut UnwindGuard<'_>,
) -> Result<*const ClapPlugin, PluginError> {
    // SAFETY: the module keeps the factory live; `host` & `host_state` outlive
    // the plugin inside `ClapCore`.
    let plugin = unsafe { factory.create_plugin(host, id.as_ptr()) };
    if plugin.is_null() {
        return Err(PluginError::Init("factory refused create_plugin".into()));
    }
    guard.plugin = plugin;
    // SAFETY: freshly created plugin.
    if !(unsafe { ClapPlugin::init(plugin) }) {
        return Err(PluginError::Init("plugin.init failed".into()));
    }
    Ok(plugin)
}

fn discover_port_layout(
    plugin_ref: &ClapPlugin,
    path: &Path,
) -> Result<DiscoveredPortLayout, PluginError> {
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
        log::warn!(
            target: "moiren::plugins",
            "clap audio ports for {}: CLAP_AUDIO_PORT_IS_MAIN sits off index 0; keeping index 0 as the main port",
            path.display()
        );
    }
    if input_channels == 0 || input_channels != output_channels {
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
    Ok(DiscoveredPortLayout {
        input_channels,
        output_channels,
        input_port_count,
        output_port_count,
        buses,
    })
}

fn collect_extensions(
    plugin_ref: &ClapPlugin,
    params: Option<&'static ClapParams>,
) -> ClapExtensions {
    let latency_ext = unsafe { extension::<ClapLatency>(plugin_ref, CLAP_EXT_LATENCY) };
    let state_ext = unsafe { extension::<ClapState>(plugin_ref, CLAP_EXT_STATE) };
    let gui_ext = unsafe { extension::<ClapPluginGui>(plugin_ref, CLAP_EXT_GUI) };
    let timer_ext =
        unsafe { extension::<ClapPluginTimerSupport>(plugin_ref, CLAP_EXT_TIMER_SUPPORT) };
    ClapExtensions {
        params,
        latency: latency_ext,
        state: state_ext,
        gui: gui_ext,
        timer: timer_ext,
    }
}

fn activate_plugin(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<(), PluginError> {
    // SAFETY: initialized plugin. `start_processing` is deferred to the first
    // realtime `process()` call so `clap.thread-check` observes the audio thread.
    if !(unsafe { ClapPlugin::activate(plugin, sample_rate, 1, max_block_frames.max(1)) }) {
        return Err(PluginError::Init(format!(
            "activate({sample_rate} Hz, max {max_block_frames} frames) failed"
        )));
    }
    Ok(())
}

fn build_rt_plumbing(
    descriptor: &PluginDescriptor,
    input_port_count: u32,
    output_port_count: u32,
    parameter_count: usize,
    max_block_frames: u32,
) -> ClapRtPlumbing {
    let input_channels = descriptor.input_channels;
    let output_channels = descriptor.output_channels;
    // Channel-pointer plumbing, all allocated here and never on the RT
    // path. The channel-pointer table is flat and never moves (Box storage),
    // so each port entry can point at its own run inside it for the
    // instance's lifetime; per call only the pointed-to slots are refreshed.
    // Inputs: the main port first, then every auxiliary input in descriptor
    // order. Outputs: the main port first, then every aux output — whose
    // runs are re-pointed at the port's scratch plane on every call.
    let main_input_channels = input_channels as usize;
    let input_plan =
        plumbing::ChannelPlan::from_buses(main_input_channels, &descriptor.buses.aux_inputs);
    let mut input_ptrs =
        vec![std::ptr::null_mut::<f32>(); input_plan.total_channels()].into_boxed_slice();
    let main_output_channels = output_channels as usize;
    let output_plan =
        plumbing::ChannelPlan::from_buses(main_output_channels, &descriptor.buses.aux_outputs);
    let mut output_ptrs =
        vec![std::ptr::null_mut::<f32>(); output_plan.total_channels()].into_boxed_slice();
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
        } else if let Some(slot) =
            plumbing::slot_of_native(&descriptor.buses.aux_inputs, index as usize)
        {
            // SAFETY: the run base is inside the never-moving `input_ptrs`
            // storage (the plan's offsets sum exactly to its length). At
            // rest the port counts as unrouted; the RT path stamps the real
            // verdict before the plugin ever sees the entry.
            let base = unsafe { plumbing::run_base(input_ptrs.as_mut_ptr(), &input_plan, slot) };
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
        } else if let Some(slot) =
            plumbing::slot_of_native(&descriptor.buses.aux_outputs, index as usize)
        {
            // SAFETY: the run base is inside the never-moving `output_ptrs`
            // storage (the plan's offsets sum exactly to its length).
            let base = unsafe { plumbing::run_base(output_ptrs.as_mut_ptr(), &output_plan, slot) };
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
    // allocated here and never written. The RT path substitutes these for
    // every unconnected, absent, or width-mismatched port with the constant
    // hint set. Each extra output port gets a scratch plane with the same
    // bounds: cleared before every call, discarded after.
    let plane_frames = max_block_frames.max(1) as usize;
    let aux_zero_planes = plumbing::zero_planes(&descriptor.buses.aux_inputs, plane_frames);
    let output_zero_planes = plumbing::zero_planes(&descriptor.buses.aux_outputs, plane_frames);
    let event_capacity = (parameter_count + 256).max(256);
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
    ClapRtPlumbing {
        input_ptrs,
        output_ptrs,
        input_buffers: input_buffers.into_boxed_slice(),
        output_buffers: output_buffers.into_boxed_slice(),
        aux_zero_planes,
        output_zero_planes,
        in_events,
        out_events,
        ui_to_rt_tx,
        ui_to_rt_rx,
        rt_to_ui_rx,
        dirty,
    }
}

fn instantiate_parts(
    source: &PluginDescriptor,
    sample_rate: f64,
    max_block_frames: u32,
) -> Result<(ClapAudio, ClapController), PluginError> {
    let module = Arc::new(load_module(&source.path)?);
    let (factory, owned, id) = select_descriptor(&module, source)?;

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
    let mut guard = UnwindGuard::new(&module, host_state);
    let plugin = create_plugin(factory, &id, &host, &mut guard)?;
    // SAFETY: the plugin object stays valid until destroy, which runs in
    // ClapCore::drop before the module or host can be released.
    let plugin_ref = unsafe { &*plugin };
    let port_layout = discover_port_layout(plugin_ref, &source.path)?;

    // SAFETY: same lifetime class as audio_ports.
    let params_ext = unsafe { extension::<ClapParams>(plugin_ref, CLAP_EXT_PARAMS) };
    let parameters = collect_parameters(plugin_ref, params_ext);
    let extensions = collect_extensions(plugin_ref, params_ext);
    let has_editor = extensions.gui.is_some();
    let is_synth = owned.is_instrument();

    activate_plugin(plugin, sample_rate, max_block_frames)?;

    // CLAP latency is queried while the plugin is active.
    let latency = extensions
        .latency
        .map_or(0, |ext| unsafe { ext.latency(plugin) });
    let input_port_count = port_layout.input_port_count;
    let output_port_count = port_layout.output_port_count;
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: source.path.clone(),
        id: owned.id,
        name: owned.name,
        vendor: owned.vendor,
        version: owned.version,
        input_channels: port_layout.input_channels,
        output_channels: port_layout.output_channels,
        is_synth,
        has_editor,
        categories: owned.features,
        buses: port_layout.buses,
    };
    let plumbing = build_rt_plumbing(
        &descriptor,
        input_port_count,
        output_port_count,
        parameters.len(),
        max_block_frames,
    );
    guard.disarm();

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
            input_ptrs: plumbing.input_ptrs,
            output_ptrs: plumbing.output_ptrs,
            input_buffers: plumbing.input_buffers,
            output_buffers: plumbing.output_buffers,
            aux_zero_planes: plumbing.aux_zero_planes,
            output_zero_planes: plumbing.output_zero_planes,
            in_events: plumbing.in_events,
            out_events: plumbing.out_events,
            ui_to_rt: plumbing.ui_to_rt_rx,
            processing_started: false,
        },
        ClapController {
            descriptor,
            parameters,
            core,
            state_ext: extensions.state,
            gui_ext: extensions.gui,
            timer_ext: extensions.timer,
            params_ext: extensions.params,
            ui_to_rt: plumbing.ui_to_rt_tx,
            rt_to_ui: plumbing.rt_to_ui_rx,
            dirty: plumbing.dirty,
            editor_created: false,
            editor_open: false,
            _not_send: PhantomData,
        },
    ))
}

/// Owned copy of a factory descriptor, read once while the factory is live.
pub(super) struct OwnedDescriptor {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) vendor: String,
    pub(super) version: String,
    pub(super) features: Vec<String>,
}

impl OwnedDescriptor {
    /// SAFETY: `info` must point at a factory-owned descriptor that stays
    /// valid for the duration of this call.
    pub(super) unsafe fn read(info: *const ClapPluginDescriptor) -> Self {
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

    pub(super) fn is_instrument(&self) -> bool {
        self.features.iter().any(|f| f == "instrument")
    }
}

pub(super) fn cstr(raw: *const c_char) -> String {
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
pub(super) unsafe fn extension<T>(plugin: &ClapPlugin, id: &[u8]) -> Option<&'static T> {
    let ptr = unsafe { extension_bytes(plugin, id) };
    (!ptr.is_null()).then(|| {
        // SAFETY: non-null plugin-owned extension, lifetime per contract.
        unsafe { &*ptr.cast::<T>() }
    })
}

/// SAFETY contract: same lifetime rules as [`extension`].
pub(super) unsafe fn extension_bytes(plugin: &ClapPlugin, id: &[u8]) -> *const c_void {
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
        // That substitution keeps real sidechain plugins safe even when a
        // caller entry is missing or carries the wrong width.
        for (slot, bus) in self.descriptor.buses.aux_inputs.iter().enumerate() {
            let native = bus.index as usize;
            let channels = bus.channels as usize;
            plumbing::assert_connected_aux_width(aux_inputs, slot, channels);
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
            let verdict =
                plumbing::refresh_aux_input(slots, plane, aux_inputs, slot, channels, block_frames);
            entry.constant_mask = match verdict {
                plumbing::AuxVerdict::Routed => 0,
                plumbing::AuxVerdict::Zeroed => constant_mask(channels),
            };
        }
        // Extra output ports (design 27 §4.2.4): every declared port gets a
        // buffer, so each aux output is fed the host's own scratch plane —
        // cleared before the call, handed to the plugin, discarded after.
        for (slot, bus) in self.descriptor.buses.aux_outputs.iter().enumerate() {
            let native = bus.index as usize;
            let channels = bus.channels as usize;
            // Same bounds-check defense as the aux inputs above.
            let Some(entry) = self.output_buffers.get_mut(native) else {
                continue;
            };
            // SAFETY: the entry's run was stamped at instantiation to this
            // port's `channels` slots inside the never-moving pointer
            // storage.
            let slots = unsafe { std::slice::from_raw_parts_mut(entry.data32, channels) };
            plumbing::refresh_scratch_output(
                slots,
                &mut self.output_zero_planes[slot],
                channels,
                block_frames,
            );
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
        let api = CLAP_WINDOW_API_WIN32.as_ptr().cast();
        if self.editor_open {
            self.close_editor();
        }
        let host_state = unsafe { &*self.core.host_state };
        host_state
            .main_thread_tag
            .store(current_thread_tag(), Ordering::Relaxed);
        *host_state
            .callbacks
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(callbacks);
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
            Ok(Ok(size)) => Ok(size),
            Ok(Err(err)) | Err(err) => {
                *host_state
                    .callbacks
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
                Err(err)
            }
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

#[cfg(test)]
mod editor_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct TaggedCallbacks(usize, Arc<AtomicUsize>);
    impl EditorHostCallbacks for TaggedCallbacks {
        fn request_resize(&self, _size: EditorSize) -> bool {
            false
        }
        fn mark_dirty(&self) {
            self.1.store(self.0, Ordering::Release);
        }
        fn request_callback(&self) {}
    }

    unsafe extern "C" fn stub_init(_: *const c_char) -> bool {
        true
    }
    unsafe extern "C" fn stub_deinit() {}
    unsafe extern "C" fn stub_get_factory(_: *const c_char) -> *const c_void {
        std::ptr::null()
    }
    unsafe extern "C" fn stub_plugin_init(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn stub_destroy(plugin: *const ClapPlugin) {
        unsafe { drop(Box::from_raw(plugin.cast_mut())) };
    }
    unsafe extern "C" fn stub_activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn stub_void(_: *const ClapPlugin) {}
    unsafe extern "C" fn stub_start(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn stub_process(_: *const ClapPlugin, _: *const ClapProcess) -> i32 {
        CLAP_PROCESS_CONTINUE
    }
    unsafe extern "C" fn stub_get_ext(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }
    unsafe extern "C" fn gui_supported(_: *const ClapPlugin, _: *const c_char, _: bool) -> bool {
        true
    }
    unsafe extern "C" fn gui_unsupported(_: *const ClapPlugin, _: *const c_char, _: bool) -> bool {
        false
    }
    unsafe extern "C" fn gui_create(_: *const ClapPlugin, _: *const c_char, _: bool) -> bool {
        true
    }
    unsafe extern "C" fn gui_destroy(_: *const ClapPlugin) {}
    unsafe extern "C" fn gui_set_scale(_: *const ClapPlugin, _: f64) -> bool {
        true
    }
    unsafe extern "C" fn gui_get_size(_: *const ClapPlugin, w: *mut u32, h: *mut u32) -> bool {
        unsafe {
            *w = 320;
            *h = 200;
        }
        true
    }
    unsafe extern "C" fn gui_can_resize(_: *const ClapPlugin) -> bool {
        false
    }
    unsafe extern "C" fn gui_adjust_size(_: *const ClapPlugin, _: *mut u32, _: *mut u32) -> bool {
        true
    }
    unsafe extern "C" fn gui_set_size(_: *const ClapPlugin, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn gui_set_parent(_: *const ClapPlugin, _: *const ClapWindow) -> bool {
        true
    }
    unsafe extern "C" fn gui_show(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn gui_hide(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn gui_preferred_api(
        _: *const ClapPlugin,
        _: *mut *const c_char,
        _: *mut bool,
    ) -> bool {
        false
    }
    unsafe extern "C" fn gui_resize_hints(
        _: *const ClapPlugin,
        _: *mut ClapGuiResizeHints,
    ) -> bool {
        false
    }
    unsafe extern "C" fn gui_set_transient(_: *const ClapPlugin, _: *const ClapWindow) -> bool {
        true
    }
    unsafe extern "C" fn gui_suggest_title(_: *const ClapPlugin, _: *const c_char) {}

    static FAKE_ENTRY: ClapEntry = ClapEntry {
        clap_version: ClapVersion {
            major: 1,
            minor: 2,
            revision: 0,
        },
        init: stub_init,
        deinit: stub_deinit,
        get_factory: stub_get_factory,
    };
    const FAKE_PLUGIN: ClapPlugin = ClapPlugin {
        desc: std::ptr::null(),
        plugin_data: std::ptr::null_mut(),
        init: stub_plugin_init,
        destroy: stub_destroy,
        activate: stub_activate,
        deactivate: stub_void,
        start_processing: stub_start,
        stop_processing: stub_void,
        reset: stub_void,
        process: stub_process,
        get_extension: stub_get_ext,
        on_main_thread: stub_void,
    };
    static GUI_OK: ClapPluginGui = ClapPluginGui {
        is_api_supported: gui_supported,
        get_preferred_api: gui_preferred_api,
        create: gui_create,
        destroy: gui_destroy,
        set_scale: gui_set_scale,
        get_size: gui_get_size,
        can_resize: gui_can_resize,
        get_resize_hints: gui_resize_hints,
        adjust_size: gui_adjust_size,
        set_size: gui_set_size,
        set_parent: gui_set_parent,
        set_transient: gui_set_transient,
        suggest_title: gui_suggest_title,
        show: gui_show,
        hide: gui_hide,
    };
    static GUI_REJECT: ClapPluginGui = ClapPluginGui {
        is_api_supported: gui_unsupported,
        get_preferred_api: gui_preferred_api,
        create: gui_create,
        destroy: gui_destroy,
        set_scale: gui_set_scale,
        get_size: gui_get_size,
        can_resize: gui_can_resize,
        get_resize_hints: gui_resize_hints,
        adjust_size: gui_adjust_size,
        set_size: gui_set_size,
        set_parent: gui_set_parent,
        set_transient: gui_set_transient,
        suggest_title: gui_suggest_title,
        show: gui_show,
        hide: gui_hide,
    };

    fn fake_controller(gui: &'static ClapPluginGui) -> (ClapController, Arc<AtomicUsize>) {
        let marker = Arc::new(AtomicUsize::new(0));
        let host_state = Box::into_raw(Box::new(ClapHostState {
            main_thread_tag: AtomicU64::new(0),
            audio_thread_tag: AtomicU64::new(0),
            processing_started: AtomicBool::new(false),
            callback_requested: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            timers: Mutex::default(),
            callbacks: Mutex::default(),
        }));
        let host = host_boxed(host_state);
        let plugin = Box::into_raw(Box::new(FAKE_PLUGIN));
        let core = Arc::new(ClapCore {
            _module: Arc::new(ClapModule {
                _module: crate::module::test_shared_module(),
                entry: &FAKE_ENTRY,
            }),
            plugin,
            _host: host,
            host_state,
        });
        let (ui_to_rt, _) = RingBuffer::new(4);
        let (_, rt_to_ui) = RingBuffer::new(4);
        let controller = ClapController {
            descriptor: PluginDescriptor {
                format: PluginFormat::Clap,
                path: Path::new("fake.clap").to_path_buf(),
                id: "com.example.fake".into(),
                name: "Fake".into(),
                vendor: String::new(),
                version: String::new(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: true,
                categories: Vec::new(),
                buses: PluginBusLayout::default(),
            },
            parameters: Vec::new(),
            core,
            state_ext: None,
            gui_ext: Some(gui),
            timer_ext: None,
            params_ext: None,
            ui_to_rt,
            rt_to_ui,
            dirty: Arc::new(AtomicBool::new(false)),
            editor_created: false,
            editor_open: false,
            _not_send: PhantomData,
        };
        (controller, marker)
    }

    #[test]
    fn open_editor_reopen_keeps_new_callbacks_and_failure_clears_callbacks() {
        let (mut controller, marker) = fake_controller(&GUI_OK);
        let parent = RawWindowHandle(std::ptr::null_mut());
        controller
            .open_editor(
                parent,
                1.0,
                Arc::new(TaggedCallbacks(1, Arc::clone(&marker))),
            )
            .expect("first open succeeds");
        controller
            .open_editor(
                parent,
                1.0,
                Arc::new(TaggedCallbacks(2, Arc::clone(&marker))),
            )
            .expect("re-open succeeds");
        let cb = unsafe { &*controller.core.host_state }
            .callbacks
            .lock()
            .unwrap()
            .clone()
            .expect("re-open must keep the new callbacks");
        cb.mark_dirty();
        assert_eq!(marker.load(Ordering::Acquire), 2);

        // Failure path must clear callbacks instead of leaving stale ones installed.
        let (mut failing, marker) = fake_controller(&GUI_REJECT);
        assert!(
            failing
                .open_editor(
                    parent,
                    1.0,
                    Arc::new(TaggedCallbacks(3, Arc::clone(&marker))),
                )
                .is_err()
        );
        assert!(
            unsafe { &*failing.core.host_state }
                .callbacks
                .lock()
                .unwrap()
                .is_none(),
            "failed open_editor must clear callbacks"
        );
    }
}
