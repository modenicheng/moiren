//! Engine adapter driving a third-party plugin instance as an `RtProcessor`.
//!
//! The plugin runs at f32 planar precision (every format's floor); the
//! engine's processing sample is bridged through preallocated f32 staging
//! buffers so both f32 and f64 graphs can host plugins. Parameter automation
//! is block-granular: each block, every parameter's effective value is
//! compared against the last pushed one and only changes are forwarded.

use moiren_plugins::{PluginAuxInput, PluginInstance, PluginParamEvent, PluginProcessAudio};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use crate::{
    buffer::{AudioBlockMut, IoMode, PreparedIo, ProcessIo, ReadPorts},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    processor::{
        ProcessContext, ProcessorError, ProcessorRole, RtProcessor, builtin::MAX_CHANNELS,
        sidechain_map::adapt_frame,
    },
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};

/// The engine-side automation schema of one plugin parameter table. The two
/// public `specs` entries differ only in where each parameter's initial value
/// comes from: the scanned defaults or the live instance's table.
fn parameter_specs(
    parameters: &[moiren_plugins::spec::PluginParameterSpec],
    initial: impl Fn(&moiren_plugins::spec::PluginParameterSpec, usize) -> f64,
    id: ProcessorId,
) -> Vec<ParamSpec> {
    parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| ParamSpec {
            key: ParameterKey {
                processor: id,
                parameter: ParameterId(parameter.id),
            },
            domain: ParamDomain::Float {
                min: parameter.min,
                max: parameter.max,
            },
            initial: ParamValue::Float(initial(parameter, index)),
        })
        .collect()
}

/// Persisted configuration of one plugin node: what to load, the parameter
/// table the scan collected by probing an instance, and an optional preset
/// to restore before the first block — either a captured state chunk or a
/// factory preset index into the scan-reported preset list. At most one
/// form is set; the app layer validates the exclusivity, and the engine
/// applies whichever is present.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSettings {
    pub descriptor: moiren_plugins::spec::PluginDescriptor,
    /// Parameter snapshot from the scanning probe; the engine's automation
    /// table is derived from it, so it must match what a fresh instance
    /// reports (the probe guarantees that at scan time). A preset restore
    /// may move the live values off this table; the processor reads the
    /// instance's own table after the restore for exactly that reason.
    pub parameters: Vec<moiren_plugins::spec::PluginParameterSpec>,
    /// State chunk captured earlier from the same plugin; applied control
    /// side right after instantiation. Restored projects carry these.
    pub preset: Option<Arc<[u8]>>,
    /// Factory preset, by its index into the scan-reported preset list
    /// (VST2 programs today); applied control side right after
    /// instantiation, after any state chunk.
    pub preset_program: Option<u32>,
    /// Monotonic structural binding/reset revision. Non-structural live GUI
    /// state checkpoints update [`Self::preset`] without incrementing this
    /// counter so active audio instances are reused seamlessly.
    pub state_revision: u64,
}

impl PluginSettings {
    /// Whether two configurations refer to the same live plugin instance
    /// identity (excluding live GUI state checkpoint bytes).
    pub fn same_instance_identity(&self, other: &Self) -> bool {
        if self.state_revision != other.state_revision
            || self.descriptor != other.descriptor
            || self.parameters != other.parameters
        {
            return false;
        }
        self.state_revision != 0
            || (self.preset == other.preset && self.preset_program == other.preset_program)
    }

    /// The engine-side automation schema of the plugin's parameters.
    /// Plugin automation values use the format's own unit (CLAP: plain
    /// values, VST2/VST3: normalized 0..1), mapped one-to-one onto
    /// `ParamDomain::Float`.
    pub fn specs(&self, id: ProcessorId) -> Vec<ParamSpec> {
        parameter_specs(&self.parameters, |parameter, _| parameter.default, id)
    }

    /// Whether this plugin can serve a node of `channels`: equal main-bus
    /// width and a finite, self-consistent parameter table.
    pub fn valid_for_channels(&self, channels: usize) -> bool {
        self.descriptor
            .effect_bus_width()
            .is_ok_and(|width| width.get() as usize == channels)
            && self.parameters.iter().all(|parameter| {
                parameter.min.is_finite()
                    && parameter.max.is_finite()
                    && parameter.min <= parameter.max
                    && parameter.default >= parameter.min
                    && parameter.default <= parameter.max
            })
    }
}

/// Prepared placeholder for a plugin whose audio output must stay silent.
pub(crate) struct SilentPlugin;

impl<S: ProcessingSample> RtProcessor<S> for SilentPlugin {
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        // Port 0 mirrors a live plugin's main bus; optional further inputs
        // are sidechain streams of any nonzero width. `process` clears only
        // the main output and never reads the extras.
        let main_bus = io.mode() == IoMode::Separate
            && io.input_count() >= 1
            && io.output_count() == 1
            && io.input_channels(0) == io.output_channels(0);
        let sidechains = (1..io.input_count()).all(|input| {
            io.input_channels(u16::try_from(input).unwrap_or(u16::MAX))
                .is_some_and(|channels| channels >= 1)
        });
        if main_bus && sidechains {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }

    fn process(
        &mut self,
        _ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        _params: ProcessParameters<'_>,
        _signals: crate::signal::ProcessSignals<'_>,
    ) {
        if let ProcessIo::Separate { mut outputs, .. } = io
            && let Some(mut output) = outputs.get_mut(0)
        {
            output.clear();
        }
    }
}

/// Control-side prepared audio instance handed from `moiren-plugins` or a
/// [`PluginLifecycleHost`](crate::host::PluginLifecycleHost) into
/// [`PluginProcessor::from_prepared`].
pub struct PreparedPluginInstance {
    pub instance: Box<dyn PluginInstance>,
    pub parameters: Vec<moiren_plugins::spec::PluginParameterSpec>,
    pub initial_values: Vec<f64>,
    pub channels: usize,
}

/// Everything the plugin's buses render against — main and aux staging
/// planes, the per-call pointer tables, the declared aux facts, and the
/// adaptation scratch — allocated exactly once at construction and only
/// ever overwritten on the RT path (see the safety argument in `render`).
/// Kept behind one box so the processor itself stays small wherever it is
/// stored inline (the compiler's binding enum).
struct BusStaging {
    /// f32 staging planes for the plugin's main bus, [channel][frame]; the
    /// plugin always renders stage-to-stage with distinct buffers.
    input_stage: Vec<Vec<f32>>,
    output_stage: Vec<Vec<f32>>,
    /// Per-call pointer tables handed to the plugin, one slot per channel.
    /// Preallocated here so `render` rebuilds them by overwrite, never by
    /// allocation; see the safety argument in `render`.
    input_table: Vec<&'static [f32]>,
    output_table: Vec<&'static mut [f32]>,
    /// Declared aux input buses, cloned from the live instance descriptor
    /// at construction (R-bg): bus k's width drives its staging planes and
    /// the view shape, and bus k rides logical input port `1 + k` (R-bh).
    aux_buses: Vec<moiren_plugins::spec::PluginAudioBus>,
    /// f32 staging planes for the aux buses, [bus][channel][frame]; every
    /// wired bus is channel-adapted into its planes before each call.
    aux_stage: Vec<Vec<Vec<f32>>>,
    /// Per-bus aux channel pointer tables, rebuilt by overwrite like the
    /// main tables above; see the safety argument in `render`.
    aux_tables: Vec<Vec<&'static [f32]>>,
    /// Per-bus aux view elements, overwritten wholesale each call.
    aux_views: Vec<PluginAuxInput<'static, 'static>>,
    /// Per-bus connectivity recorded by `stage_aux`, consumed by the view
    /// build in `render`.
    aux_connected: Vec<bool>,
    /// Frame-serial adaptation scratch: `gather` holds the f32-converted
    /// source frame (source widths are validated to `MAX_CHANNELS`),
    /// `scatter` holds the adapted frame at the widest declared width.
    gather: Vec<f32>,
    scatter: Vec<f32>,
    /// Shared plane backing every unconnected aux channel. It is never
    /// written, so the contract's all-zero slices hold without a per-call
    /// clear while the staging planes may hold live signal (R-bj).
    zero_plane: Vec<f32>,
}

/// One live plugin behind the engine's processor contract. Construction
/// (control side) instantiates and activates; `Drop` deactivates and
/// destroys. `process` is the realtime path and allocates nothing.
pub struct PluginProcessor<S> {
    instance: Box<dyn PluginInstance>,
    parameters: Vec<moiren_plugins::spec::PluginParameterSpec>,
    channels: usize,
    staging: Box<BusStaging>,
    initial_values: Vec<f64>,
    /// Edge-triggered parameter tracking: untouched defaults remain false in
    /// `pending_engine_resend` so live native GUI edits are never overwritten
    /// by stale engine defaults, while explicit changes retry across faults.
    last_engine_value: Vec<f64>,
    pending_engine_resend: Vec<bool>,
    faults: Arc<AtomicU64>,
    events: Vec<PluginParamEvent>,
    _sample: std::marker::PhantomData<S>,
}

impl<S: ProcessingSample> PluginProcessor<S> {
    /// Instantiate for the descriptor's bus width at the given engine
    /// bounds. Control side only; activation happens in the format backend.
    pub fn new(
        settings: &PluginSettings,
        sample_rate: f64,
        max_block_frames: usize,
    ) -> Result<Self, moiren_plugins::PluginError> {
        let mut instance = moiren_plugins::instantiate(
            &settings.descriptor,
            sample_rate,
            max_block_frames.max(1) as u32,
        )?;
        // Restore before reading the live values that seed the automation
        // bank. Parameter metadata still carries the factory defaults.
        if let Some(preset) = &settings.preset {
            instance.load_state(preset)?;
        }
        if let Some(program) = settings.preset_program {
            instance.select_preset(program)?;
        }
        let channels = instance.descriptor().channels() as usize;
        let parameters = instance.parameters().to_vec();
        let initial_values = parameters
            .iter()
            .map(|parameter| {
                instance.parameter_value(parameter.id).map(|value| {
                    value
                        .filter(|value| (parameter.min..=parameter.max).contains(value))
                        .unwrap_or(parameter.default)
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::from_prepared(
            PreparedPluginInstance {
                instance,
                parameters,
                initial_values,
                channels,
            },
            max_block_frames,
        ))
    }

    /// Wrap a pre-instantiated, state-restored audio half without performing
    /// any additional control-side plugin/COM calls on the calling thread.
    pub fn from_prepared(prepared: PreparedPluginInstance, max_block_frames: usize) -> Self {
        let PreparedPluginInstance {
            instance,
            parameters,
            initial_values,
            channels,
        } = prepared;
        let capacity = max_block_frames.max(1);
        let parameter_count = parameters.len();
        // Tables start with empty (promoted, truly 'static) slices; every
        // render overwrites all slots before the plugin reads them.
        let mut input_table: Vec<&'static [f32]> = Vec::with_capacity(channels);
        let mut output_table: Vec<&'static mut [f32]> = Vec::with_capacity(channels);
        for _ in 0..channels {
            input_table.push(&[]);
            output_table.push(&mut []);
        }
        // Aux facts come from the live descriptor alone (R-bg): bus k's
        // declared width shapes its planes, table, and view slot, and the
        // whole aux machinery is allocated exactly once here — the RT path
        // only ever overwrites slots.
        let aux_buses = instance.descriptor().buses.aux_inputs.clone();
        let aux_widths: Vec<usize> = aux_buses.iter().map(|bus| bus.channels as usize).collect();
        let aux_stage: Vec<Vec<Vec<f32>>> = aux_widths
            .iter()
            .map(|&width| vec![vec![0.0; capacity]; width])
            .collect();
        let mut aux_tables: Vec<Vec<&'static [f32]>> = Vec::with_capacity(aux_widths.len());
        for &width in &aux_widths {
            let mut table: Vec<&'static [f32]> = Vec::with_capacity(width);
            for _ in 0..width {
                table.push(&[]);
            }
            aux_tables.push(table);
        }
        let aux_count = aux_buses.len();
        let mut aux_views = Vec::with_capacity(aux_count);
        for _ in 0..aux_count {
            // Empty (promoted, truly 'static) channels; every render
            // overwrites the element before the plugin reads it.
            aux_views.push(PluginAuxInput {
                channels: &[],
                connected: false,
            });
        }
        Self {
            last_engine_value: initial_values.clone(),
            pending_engine_resend: vec![false; parameter_count],
            initial_values,
            faults: Arc::default(),
            instance,
            parameters,
            channels,
            staging: Box::new(BusStaging {
                input_stage: vec![vec![0.0; capacity]; channels],
                output_stage: vec![vec![0.0; capacity]; channels],
                input_table,
                output_table,
                aux_buses,
                aux_stage,
                aux_tables,
                aux_views,
                aux_connected: vec![false; aux_count],
                // Gather covers any validated source width (aux port widths
                // are bounded by `MAX_CHANNELS` in `validate_io`); scatter
                // fits the widest declared bus and is simply empty when none
                // are declared.
                gather: vec![0.0; MAX_CHANNELS],
                scatter: vec![0.0; aux_widths.iter().max().copied().unwrap_or(0)],
                // Never written: it backs every unconnected aux channel, so
                // the contract's all-zero slices hold without a per-call
                // clear (R-bj).
                zero_plane: vec![0.0; capacity],
            }),
            // One event per parameter per block is the ceiling; the RT path
            // clears and repopulates without ever growing past this.
            events: Vec::with_capacity(parameter_count),
            _sample: std::marker::PhantomData,
        }
    }

    pub(crate) fn resolve_initials(
        &mut self,
        initial: impl Fn(ParameterId, ParamValue) -> ParamValue,
    ) {
        for (index, parameter) in self.parameters.iter().enumerate() {
            let live = self.initial_values[index];
            if let ParamValue::Float(requested) =
                initial(ParameterId(parameter.id), ParamValue::Float(live))
                && (parameter.min..=parameter.max).contains(&requested)
            {
                self.initial_values[index] = requested;
                self.last_engine_value[index] = requested;
                if requested.to_bits() != live.to_bits() {
                    self.pending_engine_resend[index] = true;
                }
            }
        }
    }

    /// The automation schema this live instance serves.
    pub fn specs(&self, id: ProcessorId) -> Vec<ParamSpec> {
        parameter_specs(&self.parameters, |_, index| self.initial_values[index], id)
    }

    pub(crate) fn fault_counter(&self) -> Arc<AtomicU64> {
        self.faults.clone()
    }

    /// What the live instance itself reports about its buses, for reconciling
    /// the scanned descriptor the settings carry (R-10).
    pub fn instance_descriptor(&self) -> &moiren_plugins::spec::PluginDescriptor {
        self.instance.descriptor()
    }

    fn capacity(&self) -> usize {
        self.staging.output_stage.first().map_or(0, Vec::len)
    }

    /// Copy an engine-side input block into the f32 input stage.
    fn stage_input<'a>(&mut self, channels: impl Iterator<Item = &'a [S]>, frames: usize) {
        for (stage, channel) in self
            .staging
            .input_stage
            .iter_mut()
            .zip(channels.map(|channel| &channel[..frames]))
        {
            for (target, sample) in stage[..frames].iter_mut().zip(channel.iter()) {
                *target = sample.to_f64() as f32;
            }
        }
    }

    /// Channel-adapt every wired aux bus into its f32 planes and record
    /// per-bus connectivity for the view build in `render`. Bus k reads
    /// logical input port `1 + k` (R-bh); a port with no prepared slot —
    /// and a bus past the engine's u16 port space, which can never be
    /// wired — leaves its bus unstaged, and its view will serve the shared
    /// zero plane (R-bj). Per frame: f32-convert the source channels into
    /// the gather scratch (the same conversion as `stage_input`), adapt in
    /// the f32 domain through the shared kernel, then scatter into the
    /// bus's planes — the single adaptation path, with no equal-width fast
    /// path (R-bi).
    fn stage_aux(&mut self, inputs: &ReadPorts<'_, S>, frames: usize) {
        let staging = &mut *self.staging;
        for (bus, connected) in staging.aux_connected.iter_mut().enumerate() {
            let Some(block) = aux_port(bus).and_then(|port| inputs.get(port)) else {
                *connected = false;
                continue;
            };
            *connected = true;
            let src = block.channel_count();
            let dst = staging.aux_buses[bus].channels as usize;
            for frame in 0..frames {
                for (slot, channel) in staging.gather[..src].iter_mut().zip(block.channels()) {
                    *slot = channel[frame].to_f64() as f32;
                }
                adapt_frame(&staging.gather[..src], &mut staging.scatter[..dst]);
                for (plane, sample) in staging.aux_stage[bus]
                    .iter_mut()
                    .zip(staging.scatter[..dst].iter())
                {
                    plane[frame] = *sample;
                }
            }
        }
    }

    /// Copy the f32 output stage back into an engine-side output block.
    fn unstage_output(&self, output: &mut AudioBlockMut<'_, S>, frames: usize) {
        for (channel, stage) in output.channels_mut().zip(&self.staging.output_stage) {
            for (target, sample) in channel[..frames].iter_mut().zip(stage[..frames].iter()) {
                *target = S::from_f64(f64::from(*sample));
            }
        }
    }

    /// Run the plugin block on the staging planes and zero outputs on
    /// failure so a broken plugin cannot emit stale buffers.
    fn render(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        let staging = &mut *self.staging;
        // Rebuild the preallocated pointer tables by overwriting each slot,
        // never by allocating. SAFETY: the tables' `'static` is fictional —
        // the slices point into the staging planes, whose buffers are
        // allocated exactly once in `from_prepared` and never resized or
        // moved. Every slot is populated immediately before
        // `self.instance.process(...)`, used strictly for that single call
        // (during which nothing else touches the planes), and cleared back to
        // empty promoted `'static` slices by `clear_staging_tables` immediately
        // after `process` returns or unwinds — before any subsequent access
        // to `staging.*_stage` (including error-path zeroing and
        // `unstage_output`).
        for (slot, stage) in staging
            .input_table
            .iter_mut()
            .zip(staging.input_stage.iter())
        {
            let slice: &'static [f32] = unsafe { std::mem::transmute(&stage[..frames]) };
            *slot = slice;
        }
        for (slot, stage) in staging
            .output_table
            .iter_mut()
            .zip(staging.output_stage.iter_mut())
        {
            let slice: &'static mut [f32] = unsafe { std::mem::transmute(&mut stage[..frames]) };
            *slot = slice;
        }
        // The aux bus tables and view elements follow the same argument:
        // their planes, per-bus channel tables, and view vector are all
        // allocated exactly once in `from_prepared` and never resized or
        // moved; the build below overwrites every slot and every view
        // element (flag included) before the plugin runs, the plugin holds
        // them strictly for this single call, and `clear_staging_tables`
        // resets them to empty promoted slices immediately after `process`
        // returns or unwinds. Unconnected buses point into the shared zero plane, which
        // nothing ever writes, so their slices stay all zero without a
        // per-call clear (R-bj).
        for bus in 0..staging.aux_views.len() {
            let connected = staging.aux_connected[bus];
            let planes = &staging.aux_stage[bus];
            let table = &mut staging.aux_tables[bus];
            for (slot, stage) in table.iter_mut().zip(planes) {
                let slice: &'static [f32] = if connected {
                    let staged: &'static [f32] = unsafe { std::mem::transmute(&stage[..frames]) };
                    staged
                } else {
                    let silent: &'static [f32] =
                        unsafe { std::mem::transmute(&staging.zero_plane[..frames]) };
                    silent
                };
                *slot = slice;
            }
            let channels: &'static [&'static [f32]] = unsafe { std::mem::transmute(&table[..]) };
            staging.aux_views[bus] = PluginAuxInput {
                channels,
                connected,
            };
        }
        // All three tables go in as they are: the view keeps the slice
        // lifetime separate from the borrow of the call, so the slots'
        // fictional `'static` needs no narrowing here, and building the
        // view allocates nothing.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.instance.process(
                PluginProcessAudio {
                    main_inputs: &staging.input_table,
                    main_outputs: &mut staging.output_table,
                    aux_inputs: &staging.aux_views,
                },
                &self.events,
            )
        }));
        // Clear every ephemeral `'static` alias before any subsequent access
        // to `staging.*_stage` (normal return, error-path zeroing, or unwind).
        clear_staging_tables(staging);
        let result = match result {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        if result.is_err() {
            self.faults.fetch_add(1, Ordering::Relaxed);
            for channel in &mut staging.output_stage {
                channel[..frames].fill(0.0);
            }
            return;
        }
        self.pending_engine_resend.fill(false);
    }
}

/// Resets every ephemeral `'static` pointer table and aux view back to empty
/// promoted slices without allocating so no alias into `staging.*_stage`
/// outlives `PluginInstance::process`.
fn clear_staging_tables(staging: &mut BusStaging) {
    for view in &mut staging.aux_views {
        view.channels = &[];
        view.connected = false;
    }
    for table in &mut staging.aux_tables {
        table.fill(&[]);
    }
    staging.input_table.fill(&[]);
    for slot in &mut staging.output_table {
        *slot = &mut [];
    }
}

impl<S: ProcessingSample> RtProcessor<S> for PluginProcessor<S> {
    fn role(&self) -> ProcessorRole {
        ProcessorRole::Transform
    }

    fn latency_frames(&self) -> u32 {
        self.instance.latency_frames()
    }

    /// Plugins keep internal state and assume distinct input/output
    /// buffers, so in-place folding is never sound for them.
    fn transport_interchangeable(&self) -> bool {
        false
    }

    /// Sidechain plugs, unplugs, and width changes only rewrite auxiliary
    /// edges: the main bus pair keeps its exact-width contract, and the
    /// instance consumes whatever aux ports are wired each block through the
    /// staging layer allocated at construction (bus k rides port `1 + k`,
    /// unconnected buses serve the shared zero plane), so the same instance
    /// can migrate across such plan swaps unchanged.
    fn supports_dynamic_sidechain_io(&self) -> bool {
        true
    }

    /// The main bus pair keeps its exact-width contract. Wired aux buses
    /// join as extra reads on ports `1..=declared bus count` (R-bh), so
    /// the input count no longer pins to one; it still rejects the
    /// input-less shape, and the port scan below rejects every port the
    /// declaration does not cover. With no declared aux buses any extra
    /// port is rejected, which is exactly the previous verdict.
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        if io.input_count() < 1
            || io.output_count() != 1
            || io.input_channels(0) != Some(self.channels)
            || io.input_channels(0) != io.output_channels(0)
        {
            return Err(ProcessorError::InvalidIo);
        }
        for (port, channels) in io.input_ports() {
            let accepted = match port {
                // Port 0 is the main bus, covered by the pair checks above.
                0 => true,
                // Aux bus k rides port `1 + k`; its width is the wired
                // source stream's, bounded by the engine channel budget.
                _ if (port as usize) <= self.staging.aux_buses.len() => {
                    (1..=MAX_CHANNELS).contains(&channels)
                }
                // No declared bus to land on.
                _ => false,
            };
            if !accepted {
                return Err(ProcessorError::InvalidIo);
            }
        }
        Ok(())
    }

    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        let all_present = self
            .parameters
            .iter()
            .all(|parameter| params.float(ParameterId(parameter.id)).is_some());
        all_present
            .then_some(())
            .ok_or(ProcessorError::MissingParameter)
    }

    fn process(
        &mut self,
        _ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        _signals: crate::signal::ProcessSignals<'_>,
    ) {
        // Block-granular edge-triggered automation: forward only changes off
        // the last committed engine value or pending retries after faults.
        self.events.clear();
        for (index, parameter) in self.parameters.iter().enumerate() {
            let Some(ramp) = params.float(ParameterId(parameter.id)) else {
                continue;
            };
            let value = effective_value(ramp);
            if value.to_bits() != self.last_engine_value[index].to_bits()
                || self.pending_engine_resend[index]
            {
                self.last_engine_value[index] = value;
                self.pending_engine_resend[index] = true;
                self.events.push(PluginParamEvent {
                    parameter: parameter.id,
                    value,
                });
            }
        }
        let capacity = self.capacity();
        match io {
            ProcessIo::Separate {
                inputs,
                mut outputs,
            } => {
                let (Some(input), Some(mut output)) = (inputs.get(0), outputs.get_mut(0)) else {
                    return;
                };
                let frames = output.frames().min(capacity);
                self.stage_input(input.channels(), frames);
                self.stage_aux(&inputs, frames);
                self.render(frames);
                self.unstage_output(&mut output, frames);
            }
            // Not negotiated for plugins (transport_interchangeable is
            // false), but a single in-place pair still renders correctly
            // through the staging planes.
            ProcessIo::InPlace {
                inputs, mut pairs, ..
            } => {
                let Some(mut block) = pairs.get_mut(0, 0) else {
                    return;
                };
                let frames = block.frames().min(capacity);
                let channel_count = block.channel_count();
                self.stage_input(
                    (0..channel_count).map(|channel| block.channel(channel)),
                    frames,
                );
                self.stage_aux(&inputs, frames);
                self.render(frames);
                self.unstage_output(&mut block, frames);
            }
            ProcessIo::ReadOnly { .. } => {}
        }
    }
}

/// A ramp's effective value for block-granular automation: the constant
/// target once settled, otherwise the value at the block's first frame.
fn effective_value(ramp: FloatRamp) -> f64 {
    ramp.constant_value().unwrap_or_else(|| ramp.sample(0))
}

/// The logical input port carrying aux bus `bus`: `1 + k` (R-bh), or `None`
/// once the addition leaves the engine's u16 port space. Such a bus can
/// never be wired, so the caller treats it as unconnected — the plain
/// `1 + bus as u16` would panic in debug builds and silently wrap onto
/// port 0 (the main bus) in release ones.
fn aux_port(bus: usize) -> Option<u16> {
    u16::try_from(bus).ok().and_then(|bus| bus.checked_add(1))
}

/// Reconcile the route-relevant projection of the scanned descriptor against
/// what the freshly instantiated instance reports (R-10): the main
/// input/output widths and the aux input buses' `(index, channels)` sequence
/// — bus count and order included. Names, roles, `default_active`, aux
/// outputs, and the parameter table only shape labels and diagnostics, never
/// routing or ports, so they stay out of the comparison. The first mismatch
/// is reported as a typed [`PluginBusMismatch`]; the caller surfaces it
/// through the existing silent-plugin presentation (`bind_silent_plugin`)
/// instead of binding a processor whose staging would disagree with the
/// graph's ports.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginBusMismatch {
    #[error(
        "plugin bus layout differs from the scanned descriptor: the descriptor declares a {declared}-channel main input, the instance reports {reported}; rescan the plugin"
    )]
    MainInput { declared: u32, reported: u32 },
    #[error(
        "plugin bus layout differs from the scanned descriptor: the descriptor declares a {declared}-channel main output, the instance reports {reported}; rescan the plugin"
    )]
    MainOutput { declared: u32, reported: u32 },
    #[error(
        "plugin bus layout differs from the scanned descriptor: the descriptor declares {declared} aux input {}, the instance reports {reported}; rescan the plugin",
        aux_input_count_label(*declared)
    )]
    AuxBusCount { declared: usize, reported: usize },
    #[error(
        "plugin bus layout differs from the scanned descriptor: sidechain input {bus} declares bus index {declared}, the instance reports {reported}; rescan the plugin"
    )]
    AuxBusIndex {
        bus: usize,
        declared: u32,
        reported: u32,
    },
    #[error(
        "plugin bus layout differs from the scanned descriptor: sidechain input {bus} declares {declared} channels, the instance reports {reported}; rescan the plugin"
    )]
    AuxBusChannels {
        bus: usize,
        declared: u32,
        reported: u32,
    },
}

fn aux_input_count_label(count: usize) -> &'static str {
    if count == 1 { "bus" } else { "buses" }
}

pub fn reconcile_plugin_buses(
    scanned: &moiren_plugins::spec::PluginDescriptor,
    instance: &moiren_plugins::spec::PluginDescriptor,
) -> Result<(), PluginBusMismatch> {
    if scanned.input_channels != instance.input_channels {
        return Err(PluginBusMismatch::MainInput {
            declared: scanned.input_channels,
            reported: instance.input_channels,
        });
    }
    if scanned.output_channels != instance.output_channels {
        return Err(PluginBusMismatch::MainOutput {
            declared: scanned.output_channels,
            reported: instance.output_channels,
        });
    }
    let scanned_buses = &scanned.buses.aux_inputs;
    let instance_buses = &instance.buses.aux_inputs;
    if scanned_buses.len() != instance_buses.len() {
        return Err(PluginBusMismatch::AuxBusCount {
            declared: scanned_buses.len(),
            reported: instance_buses.len(),
        });
    }
    for (bus, (scanned_bus, instance_bus)) in
        scanned_buses.iter().zip(instance_buses.iter()).enumerate()
    {
        if scanned_bus.index != instance_bus.index {
            return Err(PluginBusMismatch::AuxBusIndex {
                bus,
                declared: scanned_bus.index,
                reported: instance_bus.index,
            });
        }
        if scanned_bus.channels != instance_bus.channels {
            return Err(PluginBusMismatch::AuxBusChannels {
                bus,
                declared: scanned_bus.channels,
                reported: instance_bus.channels,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        boundary::{ConstantSource, audio_bridge},
        compiler::{CompileConfig, NodeBindings, compile},
        runtime::EngineConfig,
    };
    use moiren_core::{
        graph::{LogicalGraph, NodeKind, SendParams},
        protocol::{ApplyAt, ParameterId, ParameterRequest, ReplyCode},
    };
    use moiren_plugins::{
        PluginError, PluginInstance, PluginProcessAudio, PluginProcessError,
        spec::{
            PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat,
            PluginParameterSpec,
        },
    };
    use std::sync::Mutex;

    struct RecordingPlugin {
        descriptor: PluginDescriptor,
        parameters: Vec<PluginParameterSpec>,
        pushed: Arc<Mutex<Vec<Vec<PluginParamEvent>>>>,
        fail_next: bool,
    }

    impl PluginInstance for RecordingPlugin {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }
        fn parameters(&self) -> &[PluginParameterSpec] {
            &self.parameters
        }
        fn latency_frames(&self) -> u32 {
            0
        }
        fn process(
            &mut self,
            audio: PluginProcessAudio<'_, '_>,
            events: &[PluginParamEvent],
        ) -> Result<(), PluginProcessError> {
            let PluginProcessAudio {
                main_outputs: outputs,
                ..
            } = audio;
            self.pushed.lock().unwrap().push(events.to_vec());
            if self.fail_next {
                self.fail_next = false;
                return Err(PluginProcessError::Clap);
            }
            for ch in outputs {
                ch.fill(0.0);
            }
            Ok(())
        }
        fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }
        fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
            Ok(None)
        }
        fn select_preset(&mut self, _: u32) -> Result<(), PluginError> {
            Ok(())
        }
        fn parameter_value(&self, _: u32) -> Result<Option<f64>, PluginError> {
            Ok(None)
        }
    }

    fn test_descriptor() -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Clap,
            path: "/test.clap".into(),
            id: "test.gain".into(),
            name: "Test".into(),
            vendor: "Moiren".into(),
            version: "1".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout::default(),
        }
    }

    /// A scanned descriptor declaring one 2-channel aux input bus, matched by
    /// a matching instance descriptor for the reconciler's happy path.
    fn aux_pair() -> (PluginDescriptor, PluginDescriptor) {
        let aux = |index: u32, channels: u32| PluginAudioBus {
            index,
            name: "Sidechain".into(),
            channels,
            role: PluginBusRole::Sidechain,
            default_active: true,
        };
        let mut scanned = test_descriptor();
        scanned.buses.aux_inputs = vec![aux(1, 2)];
        let instance = scanned.clone();
        (scanned, instance)
    }

    #[test]
    fn reconcile_accepts_matching_buses_and_label_only_drift() {
        let (scanned, mut instance) = aux_pair();
        assert_eq!(reconcile_plugin_buses(&scanned, &instance), Ok(()));
        // Labels, roles, and activation hints never route audio: they may
        // drift between the scan snapshot and the live instance.
        instance.name = "Renamed".into();
        instance.buses.aux_inputs[0].name = "Other".into();
        instance.buses.aux_inputs[0].role = PluginBusRole::Aux;
        instance.buses.aux_inputs[0].default_active = false;
        assert_eq!(reconcile_plugin_buses(&scanned, &instance), Ok(()));
    }

    #[test]
    fn reconcile_names_the_first_route_relevant_mismatch() {
        let (mut scanned, instance) = aux_pair();
        scanned.input_channels = 4;
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::MainInput {
                declared: 4,
                reported: 2,
            })
        );

        let (mut scanned, instance) = aux_pair();
        scanned.output_channels = 1;
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::MainOutput {
                declared: 1,
                reported: 2,
            })
        );

        let (mut scanned, instance) = aux_pair();
        scanned.buses.aux_inputs.push(PluginAudioBus {
            index: 2,
            name: "Extra".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: true,
        });
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::AuxBusCount {
                declared: 2,
                reported: 1,
            })
        );

        let (mut scanned, instance) = aux_pair();
        scanned.buses.aux_inputs[0].index = 5;
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::AuxBusIndex {
                bus: 0,
                declared: 5,
                reported: 1,
            })
        );

        let (mut scanned, mut instance) = aux_pair();
        scanned.buses.aux_inputs[0].channels = 2;
        instance.buses.aux_inputs[0].channels = 1;
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::AuxBusChannels {
                bus: 0,
                declared: 2,
                reported: 1,
            })
        );

        // Bus order is part of the sequence: same shapes, swapped positions.
        let (mut scanned, mut instance) = aux_pair();
        let second = PluginAudioBus {
            index: 2,
            name: "Second".into(),
            channels: 1,
            role: PluginBusRole::Sidechain,
            default_active: true,
        };
        scanned.buses.aux_inputs.push(second.clone());
        instance.buses.aux_inputs = vec![second, scanned.buses.aux_inputs[0].clone()];
        assert_eq!(
            reconcile_plugin_buses(&scanned, &instance),
            Err(PluginBusMismatch::AuxBusIndex {
                bus: 0,
                declared: 1,
                reported: 2,
            })
        );
    }

    /// The aux port mapping must stay panic-free across the whole declared
    /// bus range: `1 + bus` up to `u16::MAX`, `None` beyond — the release
    /// wrap-around onto port 0 would feed the main bus into the last aux
    /// view (the debug build would panic on the audio thread instead).
    #[test]
    fn aux_port_maps_one_plus_bus_and_refuses_the_u16_boundary() {
        assert_eq!(aux_port(0), Some(1));
        assert_eq!(aux_port(41), Some(42));
        assert_eq!(aux_port(u16::MAX as usize - 1), Some(u16::MAX));
        assert_eq!(aux_port(u16::MAX as usize), None);
        assert_eq!(aux_port(u16::MAX as usize + 1), None);
    }

    #[test]
    fn settings_identity_ignores_live_state_bytes_and_tracks_revision() {
        let base = PluginSettings {
            descriptor: test_descriptor(),
            parameters: Vec::new(),
            preset: Some(Arc::from([1u8, 2, 3].as_slice())),
            preset_program: None,
            state_revision: 1,
        };
        let mut checkpointed = base.clone();
        checkpointed.preset = Some(Arc::from([9u8, 9].as_slice()));
        assert!(base.same_instance_identity(&checkpointed));

        let mut rebound = checkpointed.clone();
        rebound.state_revision = 2;
        assert!(!base.same_instance_identity(&rebound));
    }

    #[test]
    fn edge_triggered_params_skip_untouched_defaults_even_after_fault() {
        let params = vec![
            PluginParameterSpec {
                id: 0,
                name: "Untouched".into(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
                automatable: true,
                stepped: false,
            },
            PluginParameterSpec {
                id: 1,
                name: "Edited".into(),
                min: 0.0,
                max: 1.0,
                default: 0.2,
                automatable: true,
                stepped: false,
            },
        ];
        let pushed = Arc::new(Mutex::new(Vec::new()));
        let mut proc_node = PluginProcessor::<f32>::from_prepared(
            PreparedPluginInstance {
                instance: Box::new(RecordingPlugin {
                    descriptor: test_descriptor(),
                    parameters: params.clone(),
                    pushed: Arc::clone(&pushed),
                    fail_next: true,
                }),
                parameters: params,
                initial_values: vec![0.5, 0.2],
                channels: 2,
            },
            64,
        );
        proc_node.resolve_initials(|id, current| {
            if id == ParameterId(1) {
                ParamValue::Float(0.8)
            } else {
                current
            }
        });

        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
        let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
        graph
            .connect(
                graph.get_node(source).unwrap().outputs()[0].id(),
                graph.get_node(plugin).unwrap().inputs()[0].id(),
                SendParams::default(),
            )
            .unwrap();
        graph
            .connect(
                graph.get_node(plugin).unwrap().outputs()[0].id(),
                graph.get_node(sink).unwrap().inputs()[0].id(),
                SendParams::default(),
            )
            .unwrap();

        let (writer, _reader) = audio_bridge::<f32>(2, 16, 4096).unwrap();
        let mut bindings = NodeBindings::new();
        bindings
            .bind_source(
                source,
                ConstantSource {
                    channels: 2,
                    value: 0.5,
                },
            )
            .unwrap();
        bindings.bind_plugin(plugin, proc_node).unwrap();
        bindings.bind_sink(sink, writer).unwrap();

        let mut compiled = compile(
            &graph,
            bindings,
            CompileConfig {
                engine: EngineConfig {
                    processing_sr: 48_000.0,
                    max_block_frames: 16,
                    max_events_per_block: 16,
                },
                audio_byte_budget: 65_536,
                plan_revision: 1,
                timeline_epoch: 1,
                control_capacity: 16,
                control_horizon_frames: 4096,
            },
        )
        .unwrap();

        // Block 1 injects a plugin fault -> only param 1 is pushed; param 0 is untouched.
        compiled.engine.render(4).unwrap();
        // Block 2 succeeds -> only pending param 1 retries; param 0 stays untouched.
        compiled.engine.render(4).unwrap();
        // Block 3 settles -> no params pushed.
        compiled.engine.render(4).unwrap();
        // Control change pushes param 0 once on Block 4.
        let param0 = ParameterKey {
            processor: compiled.bindings.node(plugin).unwrap(),
            parameter: ParameterId(0),
        };
        let reply = compiled.control.submit(
            ParameterRequest {
                request_id: 1,
                plan_revision: 1,
                timeline_epoch: 1,
                target: param0,
                value: ParamValue::Float(0.9),
                at: ApplyAt::NextBlock,
                ramp_frames: 0,
            },
            compiled.engine.timeline(),
        );
        assert_eq!(reply.code, ReplyCode::Accepted);
        compiled.engine.render(4).unwrap();

        let log = pushed.lock().unwrap();
        assert_eq!(log.len(), 4);
        assert_eq!(
            log[0],
            vec![PluginParamEvent {
                parameter: 1,
                value: 0.8
            }]
        );
        assert_eq!(
            log[1],
            vec![PluginParamEvent {
                parameter: 1,
                value: 0.8
            }]
        );
        assert!(log[2].is_empty());
        assert_eq!(
            log[3],
            vec![PluginParamEvent {
                parameter: 0,
                value: 0.9
            }]
        );
    }

    #[test]
    fn render_clears_ephemeral_staging_tables_on_ok_and_err() {
        let assert_tables_cleared = |proc_node: &PluginProcessor<f32>| {
            assert_eq!(proc_node.staging.input_table.len(), 2);
            assert_eq!(proc_node.staging.output_table.len(), 2);
            assert_eq!(proc_node.staging.aux_tables.len(), 1);
            assert_eq!(proc_node.staging.aux_tables[0].len(), 2);
            assert_eq!(proc_node.staging.aux_views.len(), 1);
            assert!(
                proc_node
                    .staging
                    .input_table
                    .iter()
                    .all(|slice| slice.is_empty())
            );
            assert!(
                proc_node
                    .staging
                    .output_table
                    .iter()
                    .all(|slice| slice.is_empty())
            );
            assert!(
                proc_node
                    .staging
                    .aux_tables
                    .iter()
                    .all(|table| table.iter().all(|slice| slice.is_empty()))
            );
            assert!(
                proc_node
                    .staging
                    .aux_views
                    .iter()
                    .all(|view| view.channels.is_empty() && !view.connected)
            );
        };

        let (descriptor, _) = aux_pair();
        let make = |fail_next: bool| {
            PluginProcessor::<f32>::from_prepared(
                PreparedPluginInstance {
                    instance: Box::new(RecordingPlugin {
                        descriptor: descriptor.clone(),
                        parameters: Vec::new(),
                        pushed: Arc::new(Mutex::new(Vec::new())),
                        fail_next,
                    }),
                    parameters: Vec::new(),
                    initial_values: Vec::new(),
                    channels: 2,
                },
                16,
            )
        };

        let mut ok_proc = make(false);
        ok_proc.staging.aux_connected[0] = true;
        ok_proc.render(8);
        assert_tables_cleared(&ok_proc);
        assert_eq!(ok_proc.faults.load(Ordering::Relaxed), 0);

        let mut err_proc = make(true);
        err_proc.staging.aux_connected[0] = false;
        for ch in &mut err_proc.staging.output_stage {
            ch[..8].fill(0.75);
        }
        err_proc.render(8);
        assert_tables_cleared(&err_proc);
        assert_eq!(err_proc.faults.load(Ordering::Relaxed), 1);
        assert!(
            err_proc
                .staging
                .output_stage
                .iter()
                .all(|ch| ch[..8].iter().all(|&sample| sample == 0.0))
        );
    }

    struct UnwindPlugin {
        descriptor: PluginDescriptor,
    }

    impl PluginInstance for UnwindPlugin {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }
        fn parameters(&self) -> &[PluginParameterSpec] {
            &[]
        }
        fn latency_frames(&self) -> u32 {
            0
        }
        fn process(
            &mut self,
            _audio: PluginProcessAudio<'_, '_>,
            _events: &[PluginParamEvent],
        ) -> Result<(), PluginProcessError> {
            panic!("simulated plugin process unwind");
        }
    }

    #[test]
    fn render_clears_staging_tables_when_process_unwinds() {
        let (descriptor, _) = aux_pair();
        let mut proc_node = PluginProcessor::<f32>::from_prepared(
            PreparedPluginInstance {
                instance: Box::new(UnwindPlugin { descriptor }),
                parameters: Vec::new(),
                initial_values: Vec::new(),
                channels: 2,
            },
            16,
        );
        proc_node.staging.aux_connected[0] = true;
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            proc_node.render(8);
        }));
        assert!(
            panicked.is_err(),
            "the plugin panic must propagate after cleanup"
        );
        assert!(
            proc_node
                .staging
                .input_table
                .iter()
                .all(|slice| slice.is_empty())
        );
        assert!(
            proc_node
                .staging
                .output_table
                .iter()
                .all(|slice| slice.is_empty())
        );
        assert!(
            proc_node
                .staging
                .aux_tables
                .iter()
                .all(|table| table.iter().all(|slice| slice.is_empty()))
        );
        assert!(
            proc_node
                .staging
                .aux_views
                .iter()
                .all(|view| view.channels.is_empty() && !view.connected)
        );
    }
}
