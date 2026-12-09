//! Engine adapter driving a third-party plugin instance as an `RtProcessor`.
//!
//! The plugin runs at f32 planar precision (every format's floor); the
//! engine's processing sample is bridged through preallocated f32 staging
//! buffers so both f32 and f64 graphs can host plugins. Parameter automation
//! is block-granular: each block, every parameter's effective value is
//! compared against the last pushed one and only changes are forwarded.

use moiren_plugins::{PluginInstance, PluginParamEvent};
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
    pub preset: Option<Vec<u8>>,
    /// Factory preset, by its index into the scan-reported preset list
    /// (VST2 programs today); applied control side right after
    /// instantiation, after any state chunk.
    pub preset_program: Option<u32>,
}

impl PluginSettings {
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
        if io.mode() == IoMode::Separate
            && io.input_count() == 1
            && io.output_count() == 1
            && io.input_channels(0) == io.output_channels(0)
        {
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
    /// A failed process call may have consumed any subset of its events.
    /// The next block resends values whose delivery cannot be established.
    last_pushed: Vec<Option<f64>>,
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
        let capacity = max_block_frames.max(1);
        let parameters = instance.parameters().to_vec();
        let parameter_count = parameters.len();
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
        // Tables start with empty (promoted, truly 'static) slices; every
        // render overwrites all slots before the plugin reads them.
        let mut input_table: Vec<&'static [f32]> = Vec::with_capacity(channels);
        let mut output_table: Vec<&'static mut [f32]> = Vec::with_capacity(channels);
        for _ in 0..channels {
            input_table.push(&[]);
            output_table.push(&mut []);
        }
        Ok(Self {
            last_pushed: initial_values.iter().copied().map(Some).collect(),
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
        })
    }

    pub(crate) fn resolve_initials(
        &mut self,
        initial: impl Fn(ParameterId, ParamValue) -> ParamValue,
    ) {
        for (parameter, value) in self.parameters.iter().zip(&mut self.initial_values) {
            if let ParamValue::Float(requested) =
                initial(ParameterId(parameter.id), ParamValue::Float(*value))
                && (parameter.min..=parameter.max).contains(&requested)
            {
                *value = requested;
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
        if self
            .instance
            .process(&self.input_table, &mut self.output_table, &self.events)
            .is_err()
        {
            self.faults.fetch_add(1, Ordering::Relaxed);
            self.last_pushed.fill(None);
            for channel in &mut self.output_stage {
                channel[..frames].fill(0.0);
            }
            return;
        }
        // Events are built in parameter order. Commit the diff only when
        // the plugin has accepted the block, including every queued event.
        let mut events = self.events.iter().peekable();
        for (parameter, last) in self.parameters.iter().zip(&mut self.last_pushed) {
            let Some(event) = events.peek() else { break };
            if event.parameter == parameter.id {
                *last = events.next().map(|event| event.value);
            }
        }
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
        // Block-granular automation: forward only changed values, computed
        // from each parameter's effective value at this block's start.
        self.events.clear();
        for (index, parameter) in self.parameters.iter().enumerate() {
            let Some(ramp) = params.float(ParameterId(parameter.id)) else {
                continue;
            };
            let value = effective_value(ramp);
            if Some(value) != self.last_pushed[index] {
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
