//! Control-side backend ownership is kept apart from graph-to-plan construction.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, atomic::AtomicU64},
};

use moiren_core::{
    graph::{LogicalGraph, NodeId, NodeKind, PortId, PortRole},
    protocol::{ParamValue, ParameterId, ProcessorId},
};
use moiren_signal::{LatestValue, PreparedPublisher};

use super::CompileError;
use crate::{
    boundary::{RtAudioSink, RtAudioSource, SinkAdapter, SourceAdapter},
    buffer::{PreparedIo, ProcessIo},
    control::ProcessParameters,
    processor::{
        ChannelMapperSettings, CompressorSettings, DelaySettings, DuckerSettings,
        DynamicsPublishers, EffectiveSource, EqSettings, ExpanderSettings, GateSettings,
        LimiterSettings, ProcessContext, ProcessorError, ProcessorRole, RtProcessor,
    },
    sample::ProcessingSample,
};

/// The crate-internal binding payload of a signal-publishing dynamics node
/// (design 27, S3a-7a, R-cx): the old single-publisher entries wrap their
/// reduction publisher with the effective source absent, the paired entries
/// carry both topics, so the lowering sees one shape. `None` under the
/// binding's own `Option` keeps meaning "no signals at all".
pub(crate) struct DynamicsBinding {
    pub(crate) reduction: PreparedPublisher<LatestValue<f32>>,
    pub(crate) effective_source: Option<PreparedPublisher<LatestValue<EffectiveSource>>>,
}

impl From<DynamicsPublishers> for DynamicsBinding {
    fn from(publishers: DynamicsPublishers) -> Self {
        Self {
            reduction: publishers.reduction,
            effective_source: Some(publishers.effective_source),
        }
    }
}

impl From<PreparedPublisher<LatestValue<f32>>> for DynamicsBinding {
    fn from(reduction: PreparedPublisher<LatestValue<f32>>) -> Self {
        Self {
            reduction,
            effective_source: None,
        }
    }
}

pub(super) enum Binding<S: ProcessingSample> {
    Io(Box<dyn RtProcessor<S>>),
    ReusedIo(
        crate::runtime::PlanSnapshot,
        moiren_core::protocol::ProcessorId,
    ),
    Gain(f64),
    Pan {
        position: f64,
        mono: bool,
        swap: bool,
    },
    Compressor(CompressorSettings, Option<DynamicsBinding>),
    Eq(EqSettings),
    Gate(GateSettings, Option<DynamicsBinding>),
    Expander(ExpanderSettings, Option<DynamicsPublishers>),
    Ducker(
        DuckerSettings,
        Option<(DynamicsPublishers, PreparedPublisher<LatestValue<f32>>)>,
    ),
    Limiter(LimiterSettings, Option<DynamicsBinding>),
    Delay(DelaySettings),
    ChannelMapper(ChannelMapperSettings),
    /// A live plugin instance with the parameter schema it serves; the
    /// schema must reach the plan's spec table alongside the kernel.
    Plugin(crate::processor::plugin::PluginProcessor<S>),
    ReusedPlugin {
        basis: crate::runtime::PlanSnapshot,
        previous: ProcessorId,
        faults: Arc<AtomicU64>,
        initials: Vec<(ParameterId, ParamValue)>,
    },
    SilentPlugin(Option<String>),
    Observed(NodeKind, Box<dyn crate::processor::RtObserver<S>>),
    Unmanaged(NodeKind),
}

/// Prepared backend ownership and initial DSP values, separate from editable
/// topology. All methods and all destruction are control-side operations.
pub struct NodeBindings<S: ProcessingSample> {
    pub(crate) work_points: BTreeMap<NodeId, crate::processor::builtin::PointPublisher>,
    pub(super) strips: BTreeMap<NodeId, crate::processor::StripConfig>,
    pub(super) observer_reuse: BTreeMap<NodeId, moiren_core::protocol::ProcessorId>,
    nodes: BTreeMap<NodeId, Binding<S>>,
    observers: BTreeMap<PortId, Vec<Box<dyn crate::processor::RtObserver<S>>>>,
    input_observers: BTreeMap<PortId, Vec<Box<dyn crate::processor::RtObserver<S>>>>,
}
impl<S: ProcessingSample> Default for NodeBindings<S> {
    fn default() -> Self {
        Self::new()
    }
}
impl<S: ProcessingSample> NodeBindings<S> {
    pub fn new() -> Self {
        Self {
            work_points: BTreeMap::new(),
            strips: BTreeMap::new(),
            observer_reuse: BTreeMap::new(),
            nodes: BTreeMap::new(),
            observers: BTreeMap::new(),
            input_observers: BTreeMap::new(),
        }
    }

    pub fn contains_node(&self, node: NodeId) -> bool {
        self.nodes.contains_key(&node)
    }

    pub fn bind_strip(&mut self, node: NodeId, config: crate::processor::StripConfig) {
        self.strips.insert(node, config);
    }

    /// Reuse a node's independent observer during compile_update. The caller
    /// asserts unchanged configuration; the swap validates its DSP/IO schema.
    /// Retain the original reader rather than the newly prepared placeholder's.
    pub fn bind_observer_reuse(
        &mut self,
        node: NodeId,
        previous: moiren_core::protocol::ProcessorId,
    ) -> Result<(), CompileError> {
        match self.observer_reuse.entry(node) {
            Entry::Vacant(entry) => {
                entry.insert(previous);
                Ok(())
            }
            Entry::Occupied(_) => Err(CompileError::DuplicateBinding { node }),
        }
    }

    pub(super) fn bind_reused_io(
        &mut self,
        node: NodeId,
        basis: crate::runtime::PlanSnapshot,
        processor: moiren_core::protocol::ProcessorId,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::ReusedIo(basis, processor))
    }

    pub(super) fn take(&mut self, node: NodeId) -> Option<Binding<S>> {
        self.nodes.remove(&node)
    }

    pub(super) fn take_observers(
        &mut self,
        port: PortId,
    ) -> Option<Vec<Box<dyn crate::processor::RtObserver<S>>>> {
        self.observers.remove(&port)
    }
    pub(super) fn take_input_observers(
        &mut self,
        port: PortId,
    ) -> Option<Vec<Box<dyn crate::processor::RtObserver<S>>>> {
        self.input_observers.remove(&port)
    }

    pub(super) fn has_input_observers(&self, port: PortId) -> bool {
        self.input_observers.contains_key(&port)
    }

    pub(super) fn validate(&self, graph: &LogicalGraph) -> Result<(), CompileError> {
        for (&node, config) in &self.strips {
            let graph_node = graph.get_node(node)?;
            let ports = if graph_node.kind() == NodeKind::Sink {
                graph_node.inputs()
            } else {
                graph_node.outputs()
            };
            // One node control is applied independently to every output stream.
            // A channel selector must therefore be valid for all their widths.
            if !ports.iter().all(|port| config.valid(port.channels())) {
                return Err(CompileError::BindingKind { node });
            }
        }
        for (&id, binding) in &self.nodes {
            let kind = graph.get_node(id)?.kind();
            let valid = match (kind, binding) {
                (NodeKind::Source, Binding::Io(p)) => p.role() == ProcessorRole::Source,
                (NodeKind::Sink, Binding::Io(p)) => p.role() == ProcessorRole::Sink,
                (NodeKind::MediaPlaylist, Binding::Io(p)) => p.role() == ProcessorRole::Source,
                (NodeKind::Source, Binding::ReusedIo(basis, processor)) => {
                    basis.processor_role(*processor) == Some(ProcessorRole::Source)
                }
                (NodeKind::MediaPlaylist, Binding::ReusedIo(basis, processor)) => {
                    basis.processor_role(*processor) == Some(ProcessorRole::Source)
                }
                (NodeKind::Sink, Binding::ReusedIo(basis, processor)) => {
                    basis.processor_role(*processor) == Some(ProcessorRole::Sink)
                }
                (NodeKind::Gain, Binding::Gain(_)) | (NodeKind::Pan, Binding::Pan { .. }) => true,
                (NodeKind::Compressor, Binding::Compressor(_, _)) => true,
                (NodeKind::Eq, Binding::Eq(_))
                | (NodeKind::Gate, Binding::Gate(..))
                | (NodeKind::Expander, Binding::Expander(..))
                | (NodeKind::Ducker, Binding::Ducker(..))
                | (NodeKind::Limiter, Binding::Limiter(_, _))
                | (NodeKind::Delay, Binding::Delay(_))
                | (NodeKind::ChannelMapper, Binding::ChannelMapper(_)) => true,
                (NodeKind::Plugin, Binding::Plugin(_) | Binding::SilentPlugin(_)) => true,
                (
                    NodeKind::Plugin,
                    Binding::ReusedPlugin {
                        basis, previous, ..
                    },
                ) => basis.processor_role(*previous) == Some(ProcessorRole::Transform),
                (kind, Binding::Unmanaged(expected)) => kind == *expected,
                (kind, Binding::Observed(expected, _)) => kind == *expected,
                _ => false,
            };
            if !valid {
                return Err(CompileError::BindingKind { node: id });
            }
        }
        for &port in self.observers.keys() {
            let graph_port = graph
                .get_port(port)
                .map_err(|_| CompileError::ObserverPortNotFound { port })?;
            if graph_port.role() != PortRole::Output {
                return Err(CompileError::ObserverInputPort { port });
            }
        }
        for &port in self.input_observers.keys() {
            let graph_port = graph
                .get_port(port)
                .map_err(|_| CompileError::ObserverPortNotFound { port })?;
            if graph_port.role() != PortRole::Input {
                return Err(CompileError::ObserverOutputPort { port });
            }
        }
        Ok(())
    }

    fn insert(&mut self, node: NodeId, binding: Binding<S>) -> Result<(), CompileError> {
        // Entry preserves the first binding on error and avoids a second lookup.
        match self.nodes.entry(node) {
            Entry::Vacant(entry) => {
                entry.insert(binding);
                Ok(())
            }
            Entry::Occupied(_) => Err(CompileError::DuplicateBinding { node }),
        }
    }
    pub fn bind_source(
        &mut self,
        node: NodeId,
        source: impl RtAudioSource<S> + 'static,
    ) -> Result<(), CompileError> {
        self.bind_io(node, SourceAdapter(source))
    }
    pub fn bind_sink(
        &mut self,
        node: NodeId,
        sink: impl RtAudioSink<S> + 'static,
    ) -> Result<(), CompileError> {
        self.bind_io(node, SinkAdapter(sink))
    }
    /// Prepare the realtime media source for a playlist node and return the
    /// control-side feed that playback sessions push into. The source binds
    /// as a plain IO source, so compatible updates transfer it like any
    /// other prepared endpoint.
    pub fn bind_media_source(
        &mut self,
        node: NodeId,
        channels: usize,
        settings: crate::media::MediaSettings,
    ) -> Result<crate::media::MediaFeed, CompileError> {
        let (source, feed) = crate::media::media_source(channels, settings)
            .map_err(|_| CompileError::BindingKind { node })?;
        self.bind_source(node, source)?;
        Ok(feed)
    }
    /// Also accepts already prepared InputNode/OutputNode with their telemetry.
    pub fn bind_io(
        &mut self,
        node: NodeId,
        processor: impl RtProcessor<S> + 'static,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Io(Box::new(processor)))
    }
    pub fn bind_gain(&mut self, node: NodeId, initial: f64) -> Result<(), CompileError> {
        self.insert(node, Binding::Gain(initial))
    }
    pub fn bind_pan(&mut self, node: NodeId, initial: f64) -> Result<(), CompileError> {
        self.bind_pan_with_stereo(node, initial, false, false)
    }
    pub fn bind_pan_with_stereo(
        &mut self,
        node: NodeId,
        position: f64,
        mono: bool,
        swap: bool,
    ) -> Result<(), CompileError> {
        self.insert(
            node,
            Binding::Pan {
                position,
                mono,
                swap,
            },
        )
    }
    pub fn bind_compressor(
        &mut self,
        node: NodeId,
        settings: CompressorSettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Compressor(settings, None))
    }

    /// Reduction-only signal binding: the semantics of the pre-existing entry
    /// are frozen (design 27, S3a-7a, R-cx) — no effective-source topic.
    pub fn bind_compressor_with_signal(
        &mut self,
        node: NodeId,
        settings: CompressorSettings,
        publisher: moiren_signal::PreparedPublisher<moiren_signal::LatestValue<f32>>,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Compressor(settings, Some(publisher.into())))
    }

    /// Paired signal binding (design 27, S3a-7a): both dynamics topics are
    /// prepared together, so the node publishes the reduction and the
    /// effective source or neither.
    pub fn bind_compressor_with_signals(
        &mut self,
        node: NodeId,
        settings: CompressorSettings,
        publishers: DynamicsPublishers,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Compressor(settings, Some(publishers.into())))
    }

    pub fn bind_eq(&mut self, node: NodeId, settings: EqSettings) -> Result<(), CompileError> {
        self.insert(node, Binding::Eq(settings))
    }
    pub fn bind_ducker(
        &mut self,
        node: NodeId,
        settings: DuckerSettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Ducker(settings, None))
    }

    pub(crate) fn bind_ducker_with_signals(
        &mut self,
        node: NodeId,
        settings: DuckerSettings,
        publishers: DynamicsPublishers,
        detector_level: PreparedPublisher<LatestValue<f32>>,
    ) -> Result<(), CompileError> {
        self.insert(
            node,
            Binding::Ducker(settings, Some((publishers, detector_level))),
        )
    }

    pub fn bind_expander(
        &mut self,
        node: NodeId,
        settings: ExpanderSettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Expander(settings, None))
    }
    pub(crate) fn bind_expander_with_signals(
        &mut self,
        node: NodeId,
        settings: ExpanderSettings,
        publishers: DynamicsPublishers,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Expander(settings, Some(publishers)))
    }
    pub fn bind_gate(&mut self, node: NodeId, settings: GateSettings) -> Result<(), CompileError> {
        self.insert(node, Binding::Gate(settings, None))
    }

    /// Paired signal binding; see [`NodeBindings::bind_compressor_with_signals`].
    pub(crate) fn bind_gate_with_signals(
        &mut self,
        node: NodeId,
        settings: GateSettings,
        publishers: DynamicsPublishers,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Gate(settings, Some(publishers.into())))
    }
    pub fn bind_limiter(
        &mut self,
        node: NodeId,
        settings: LimiterSettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Limiter(settings, None))
    }

    /// Paired signal binding; see [`NodeBindings::bind_compressor_with_signals`].
    pub(crate) fn bind_limiter_with_signals(
        &mut self,
        node: NodeId,
        settings: LimiterSettings,
        publishers: DynamicsPublishers,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Limiter(settings, Some(publishers.into())))
    }
    pub fn bind_delay(
        &mut self,
        node: NodeId,
        settings: DelaySettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Delay(settings))
    }
    pub fn bind_channel_mapper(
        &mut self,
        node: NodeId,
        settings: ChannelMapperSettings,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::ChannelMapper(settings))
    }
    pub fn bind_plugin(
        &mut self,
        node: NodeId,
        processor: crate::processor::plugin::PluginProcessor<S>,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::Plugin(processor))
    }
    pub(crate) fn bind_reused_plugin(
        &mut self,
        node: NodeId,
        basis: crate::runtime::PlanSnapshot,
        previous: ProcessorId,
        faults: Arc<AtomicU64>,
        initials: Vec<(ParameterId, ParamValue)>,
    ) -> Result<(), CompileError> {
        self.insert(
            node,
            Binding::ReusedPlugin {
                basis,
                previous,
                faults,
                initials,
            },
        )
    }

    /// Bind the silent stand-in kernel used when a plugin instance is
    /// unavailable: the host's prepare path and the compiler tests share it,
    /// so it stays part of the public binding surface.
    pub fn bind_silent_plugin(
        &mut self,
        node: NodeId,
        failure: Option<String>,
    ) -> Result<(), CompileError> {
        self.insert(node, Binding::SilentPlugin(failure))
    }

    /// Bind a node whose processing is the implicit PassThrough, with all
    /// observation attached through the signal path instead (Meter nodes:
    /// their level signal is prepared by the host's `prepare_levels`).
    pub fn bind_unmanaged(&mut self, node: NodeId, kind: NodeKind) -> Result<(), CompileError> {
        self.insert(node, Binding::Unmanaged(kind))
    }
    pub fn bind_recorder(
        &mut self,
        node: NodeId,
        channels: usize,
        settings: crate::recorder::RecorderSettings,
    ) -> Result<crate::recorder::RecorderReader, CompileError> {
        let (recorder, reader) = crate::recorder::recorder(channels, settings)
            .map_err(|_| CompileError::BindingKind { node })?;
        self.insert(
            node,
            Binding::Observed(NodeKind::Recorder, Box::new(recorder)),
        )?;
        Ok(reader)
    }
    pub fn bind_spectrum(
        &mut self,
        node: NodeId,
        analyzer: crate::spectrum::SignalSpectrumAnalyzer,
    ) -> Result<(), CompileError> {
        self.insert(
            node,
            Binding::Observed(NodeKind::SpectrumAnalyzer, Box::new(analyzer)),
        )
    }

    pub fn observe_output(
        &mut self,
        port: PortId,
        observer: impl crate::processor::RtObserver<S> + 'static,
    ) -> Result<(), CompileError> {
        self.observers
            .entry(port)
            .or_default()
            .push(Box::new(observer));
        Ok(())
    }
    /// Observe the actual node input after edge sends, including initialized
    /// silence when disconnected. Preparation owns the observer allocation.
    /// An unconnected `Sidechain` port observes a dedicated silence slot no
    /// processor ever reads.
    pub fn observe_input(
        &mut self,
        port: PortId,
        observer: impl crate::processor::RtObserver<S> + 'static,
    ) -> Result<(), CompileError> {
        self.input_observers
            .entry(port)
            .or_default()
            .push(Box::new(observer));
        Ok(())
    }
}

// Forwarding a boxed user processor preserves its role and validation hooks.
// This wrapper stays private, avoiding a blanket public Box implementation.
pub(super) struct BoundIo<S: ProcessingSample>(pub(super) Box<dyn RtProcessor<S>>);
impl<S: ProcessingSample> RtProcessor<S> for BoundIo<S> {
    fn state_type_id(&self) -> std::any::TypeId {
        self.0.state_type_id()
    }
    fn role(&self) -> ProcessorRole {
        self.0.role()
    }
    fn latency_frames(&self) -> u32 {
        self.0.latency_frames()
    }
    fn transport_interchangeable(&self) -> bool {
        self.0.transport_interchangeable()
    }
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        self.0.validate_io(io)
    }
    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        self.0.validate_parameters(params)
    }
    fn process(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        signals: crate::signal::ProcessSignals<'_>,
    ) {
        self.0.process(ctx, io, params, signals);
    }
    fn signal_bindings(&self) -> &[moiren_signal::ErasedBinding] {
        self.0.signal_bindings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boundary::ConstantSource;

    #[test]
    fn type_erased_io_forwards_concrete_dsp_identity() {
        let bound = BoundIo::<f64>(Box::new(SourceAdapter(ConstantSource {
            channels: 2,
            value: 1.0,
        })));
        assert_eq!(
            bound.state_type_id(),
            std::any::TypeId::of::<SourceAdapter<ConstantSource>>()
        );
        assert_ne!(
            bound.state_type_id(),
            std::any::TypeId::of::<BoundIo<f64>>()
        );
    }
}
