//! Engine adapter driving a third-party plugin instance as an `RtProcessor`.
//!
//! The plugin runs at f32 planar precision (every format's floor); the
//! engine's processing sample is bridged through preallocated f32 staging
//! buffers so both f32 and f64 graphs can host plugins. Parameter automation
//! is block-granular: each block, every parameter's effective value is
//! compared against the last pushed one and only changes are forwarded.

use moiren_plugins::{PluginInstance, PluginParamEvent, PluginProcessAudio};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use crate::{
    buffer::{AudioBlockMut, IoMode, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    processor::{ProcessContext, ProcessorError, ProcessorRole, RtProcessor},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};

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
        self.parameters
            .iter()
            .map(|parameter| ParamSpec {
                key: ParameterKey {
                    processor: id,
                    parameter: ParameterId(parameter.id),
                },
                domain: ParamDomain::Float {
                    min: parameter.min,
                    max: parameter.max,
                },
                initial: ParamValue::Float(parameter.default),
            })
            .collect()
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

/// One live plugin behind the engine's processor contract. Construction
/// (control side) instantiates and activates; `Drop` deactivates and
/// destroys. `process` is the realtime path and allocates nothing.
pub struct PluginProcessor<S> {
    instance: Box<dyn PluginInstance>,
    parameters: Vec<moiren_plugins::spec::PluginParameterSpec>,
    channels: usize,
    /// f32 staging planes for the plugin's buses, [channel][frame]; the
    /// plugin always renders stage-to-stage with distinct buffers.
    input_stage: Vec<Vec<f32>>,
    output_stage: Vec<Vec<f32>>,
    /// Per-call pointer tables handed to the plugin, one slot per channel.
    /// Preallocated here so `render` rebuilds them by overwrite, never by
    /// allocation; see the safety argument in `render`.
    input_table: Vec<&'static [f32]>,
    output_table: Vec<&'static mut [f32]>,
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
        Self {
            last_engine_value: initial_values.clone(),
            pending_engine_resend: vec![false; parameter_count],
            initial_values,
            faults: Arc::default(),
            instance,
            parameters,
            channels,
            input_stage: vec![vec![0.0; capacity]; channels],
            output_stage: vec![vec![0.0; capacity]; channels],
            input_table,
            output_table,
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
        self.parameters
            .iter()
            .zip(&self.initial_values)
            .map(|(parameter, &initial)| ParamSpec {
                key: ParameterKey {
                    processor: id,
                    parameter: ParameterId(parameter.id),
                },
                domain: ParamDomain::Float {
                    min: parameter.min,
                    max: parameter.max,
                },
                initial: ParamValue::Float(initial),
            })
            .collect()
    }

    pub(crate) fn fault_counter(&self) -> Arc<AtomicU64> {
        self.faults.clone()
    }

    fn capacity(&self) -> usize {
        self.output_stage.first().map_or(0, Vec::len)
    }

    /// Copy an engine-side input block into the f32 input stage.
    fn stage_input<'a>(&mut self, channels: impl Iterator<Item = &'a [S]>, frames: usize) {
        for (stage, channel) in self
            .input_stage
            .iter_mut()
            .zip(channels.map(|channel| &channel[..frames]))
        {
            for (target, sample) in stage[..frames].iter_mut().zip(channel.iter()) {
                *target = sample.to_f64() as f32;
            }
        }
    }

    /// Copy the f32 output stage back into an engine-side output block.
    fn unstage_output(&self, output: &mut AudioBlockMut<'_, S>, frames: usize) {
        for (channel, stage) in output.channels_mut().zip(&self.output_stage) {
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
        // Rebuild the preallocated pointer tables by overwriting each slot,
        // never by allocating. SAFETY: the tables' 'static is fictional —
        // the slices point into the staging planes, whose buffers are
        // allocated exactly once in `new` and never resized or moved, so
        // the references stay valid for the processor's lifetime. Each call
        // overwrites every slot before the plugin reads it, so no stale
        // reference is ever used, and the plugin holds the output slices
        // exclusively for exactly one call, during which nothing else
        // touches the planes.
        for (slot, stage) in self.input_table.iter_mut().zip(self.input_stage.iter()) {
            let slice: &'static [f32] = unsafe { std::mem::transmute(&stage[..frames]) };
            *slot = slice;
        }
        for (slot, stage) in self
            .output_table
            .iter_mut()
            .zip(self.output_stage.iter_mut())
        {
            let slice: &'static mut [f32] = unsafe { std::mem::transmute(&mut stage[..frames]) };
            *slot = slice;
        }
        // Both tables go in as they are: the view keeps the slice lifetime
        // separate from the borrow of the call, so the slots' fictional
        // `'static` needs no narrowing here. `aux_inputs: &[]` is a
        // const-promoted empty slice: no plugin node has aux buses to route
        // yet, and building the view allocates nothing.
        if self
            .instance
            .process(
                PluginProcessAudio {
                    main_inputs: &self.input_table,
                    main_outputs: &mut self.output_table,
                    aux_inputs: &[],
                },
                &self.events,
            )
            .is_err()
        {
            self.faults.fetch_add(1, Ordering::Relaxed);
            for channel in &mut self.output_stage {
                channel[..frames].fill(0.0);
            }
            return;
        }
        self.pending_engine_resend.fill(false);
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

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        if io.input_count() != 1
            || io.output_count() != 1
            || io.input_channels(0) != Some(self.channels)
            || io.input_channels(0) != io.output_channels(0)
        {
            return Err(ProcessorError::InvalidIo);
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
                self.render(frames);
                self.unstage_output(&mut output, frames);
            }
            // Not negotiated for plugins (transport_interchangeable is
            // false), but a single in-place pair still renders correctly
            // through the staging planes.
            ProcessIo::InPlace { mut pairs, .. } => {
                let Some(mut block) = pairs.get_mut(0, 0) else {
                    return;
                };
                let frames = block.frames().min(capacity);
                let channel_count = block.channel_count();
                self.stage_input(
                    (0..channel_count).map(|channel| block.channel(channel)),
                    frames,
                );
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
        spec::{PluginBusLayout, PluginDescriptor, PluginFormat, PluginParameterSpec},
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
}
