//! Non-RT graph lowering, fused Bus mixing, and lifetime-based buffer planning.
//! The dedicated-slot reference path remains available for equivalence checks.
use std::{collections::BTreeMap, mem::size_of};

use moiren_core::{
    graph::{EdgeId, GraphError, LogicalGraph, NodeId, SendTap},
    protocol::{ParameterId, ParameterKey, ProcessorId},
};
use thiserror::Error;

use crate::{
    buffer::{BufferArena, BufferError},
    control::{ControlError, ControlPort, parameter_channel},
    runtime::{Engine, EngineConfig, ExecutionPlan, RtResources, RuntimeError},
    sample::ProcessingSample,
    signal::SignalPlanError,
};

mod bindings;
mod observers;
mod plan;
pub(crate) mod send;
mod storage;
mod update;

pub use update::{
    CompiledUpdate, UpdateCompileError, UpdateReuse, compile_update, compile_update_with_reuse,
};

pub use bindings::NodeBindings;

#[derive(Debug, Clone, Copy)]
pub struct CompileConfig {
    pub engine: EngineConfig,
    /// Audio slab only; excludes processors, queues and metadata.
    pub audio_byte_budget: usize,
    pub plan_revision: u64,
    pub timeline_epoch: u64,
    pub control_capacity: usize,
    pub control_horizon_frames: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CompileError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Buffer(#[from] BufferError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error("IO node {node:?} has no prepared source/sink binding")]
    MissingBinding { node: NodeId },
    #[error("node {node:?} was bound more than once")]
    DuplicateBinding { node: NodeId },
    #[error("binding does not match node {node:?}'s kind or IO role")]
    BindingKind { node: NodeId },
    #[error("edge {edge:?} uses PreFader without a defined channel-strip tap")]
    UnsupportedTap { edge: EdgeId },
    #[error(
        "edge {edge:?} has nonzero pan on {channels} channels; only stereo balance is supported"
    )]
    UnsupportedPan { edge: EdgeId, channels: usize },
    #[error("compiled processor identifier capacity exhausted")]
    TooManyProcessors,
    #[error("signal bindings require compile_with_signals and a host control")]
    SignalsRequireHost,
    #[error("observer target port {port:?} does not exist")]
    ObserverPortNotFound { port: moiren_core::graph::PortId },
    #[error("observer target port {port:?} is an input port")]
    ObserverInputPort { port: moiren_core::graph::PortId },
    #[error("input observer targets an output port: {port:?}")]
    ObserverOutputPort { port: moiren_core::graph::PortId },
    #[error(transparent)]
    Signal(#[from] SignalPlanError),
}

#[derive(Debug, Clone, Copy)]
pub struct SendParameterKeys {
    pub gain: ParameterKey,
    pub pan: ParameterKey,
    pub mute: ParameterKey,
}
/// Parameter keys of one compiled strip instance. `gain` is absent on
/// PRE-fader instances, whose gain stays at unity by construction.
#[derive(Debug, Clone, Copy)]
pub struct StripParameterKeys {
    pub gain: Option<ParameterKey>,
    pub balance: ParameterKey,
    pub mode: ParameterKey,
    pub effective_mute: ParameterKey,
}
/// Plan-local bindings. Recompilation requires obtaining the new map and
/// submitting parameters with that plan's revision/epoch.
pub struct CompiledBindings {
    nodes: BTreeMap<NodeId, ProcessorId>,
    observers: BTreeMap<NodeId, ProcessorId>,
    edges: BTreeMap<EdgeId, SendParameterKeys>,
    rack_slots: BTreeMap<(NodeId, u32), ProcessorId>,
    plugin_faults: BTreeMap<NodeId, std::sync::Arc<std::sync::atomic::AtomicU64>>,
    /// Every compiled strip instance of a node: POST per output/sink-input
    /// stream plus the PRE tap instances. One logical strip target fans out
    /// to all of them.
    strips: BTreeMap<NodeId, Vec<StripParameterKeys>>,
}
impl CompiledBindings {
    /// The independent observer owned by a Meter, Recorder or SpectrumAnalyzer
    /// node, distinct from its pass-through audio processor.
    pub fn observer(&self, node: NodeId) -> Option<ProcessorId> {
        self.observers.get(&node).copied()
    }

    pub fn node(&self, node: NodeId) -> Option<ProcessorId> {
        self.nodes.get(&node).copied()
    }
    pub fn edge(&self, edge: EdgeId) -> Option<SendParameterKeys> {
        self.edges.get(&edge).copied()
    }
    /// Stable slot identity resolved to this plan's processor and parameter keys.
    pub fn rack_slot(&self, node: NodeId, slot: u32) -> Option<ProcessorId> {
        self.rack_slots.get(&(node, slot)).copied()
    }
    /// Failed plugin blocks by node, from this plan's own processors.
    pub fn plugin_faults(&self) -> impl Iterator<Item = (NodeId, u64)> + '_ {
        self.plugin_faults
            .iter()
            .map(|(&node, counter)| (node, counter.load(std::sync::atomic::Ordering::Relaxed)))
    }

    pub fn strips(&self, node: NodeId) -> Option<&[StripParameterKeys]> {
        self.strips.get(&node).map(Vec::as_slice)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileStats {
    pub node_count: usize,
    pub edge_count: usize,
    pub operation_count: usize,
    pub slot_count: usize,
    pub audio_bytes: usize,
    /// Scheduled operations replacing a group of logical processors.
    pub fused_operation_count: usize,
    /// Fused Send + Bus operations (zero on the reference path).
    pub mix_operation_count: usize,
    /// Unary operations whose last-use input also stores their output.
    pub in_place_count: usize,
}
pub struct CompiledGraph<S: ProcessingSample> {
    pub engine: Engine<S>,
    pub control: ControlPort,
    pub bindings: CompiledBindings,
    pub stats: CompileStats,
}

/// Compile and prepare entirely off the realtime thread. Unsupported edge
/// semantics are diagnosed before consuming any backend into an engine.
pub fn compile<S: ProcessingSample>(
    graph: &LogicalGraph,
    bindings: NodeBindings<S>,
    config: CompileConfig,
) -> Result<CompiledGraph<S>, CompileError> {
    compile_inner(graph, bindings, config, None, true)
}

/// Compile using the original one-processor-per-edge schedule. This is kept
/// as a correctness oracle for optimized lowering and for diagnostics.
pub fn compile_reference<S: ProcessingSample>(
    graph: &LogicalGraph,
    bindings: NodeBindings<S>,
    config: CompileConfig,
) -> Result<CompiledGraph<S>, CompileError> {
    compile_inner(graph, bindings, config, None, false)
}

pub fn compile_with_signals<S: ProcessingSample>(
    graph: &LogicalGraph,
    bindings: NodeBindings<S>,
    config: CompileConfig,
    host: &moiren_signal::HostControl,
) -> Result<CompiledGraph<S>, CompileError> {
    compile_inner(graph, bindings, config, Some(host), true)
}

fn compile_inner<S: ProcessingSample>(
    graph: &LogicalGraph,
    mut bindings: NodeBindings<S>,
    config: CompileConfig,
    host: Option<&moiren_signal::HostControl>,
    optimized: bool,
) -> Result<CompiledGraph<S>, CompileError> {
    let cfg = config.engine;
    cfg.validated()?;
    graph.validate()?;
    for edge in graph.edges() {
        if edge.params().tap == SendTap::PreFader
            && graph.get_node(edge.src())?.kind() != moiren_core::graph::NodeKind::Gain
            && !bindings.strips.contains_key(&edge.src())
        {
            return Err(CompileError::UnsupportedTap { edge: edge.id() });
        }
        let channels = graph.get_port(edge.src_port())?.channels();
        if channels != 2 && edge.params().pan != 0.0 {
            return Err(CompileError::UnsupportedPan {
                edge: edge.id(),
                channels,
            });
        }
    }
    bindings.validate(graph)?;
    let (mut builder, mapping) = plan::build(
        graph,
        &mut bindings,
        cfg.max_block_frames,
        cfg.processing_sr,
        optimized,
    )?;
    for ((node, slot, parameter), value) in bindings.rack_initial {
        let parameter = ParameterId(parameter);
        let processor = mapping
            .rack_slot(node, slot)
            .ok_or(CompileError::BindingKind { node })?;
        let spec = builder
            .params
            .iter_mut()
            .find(|spec| {
                spec.key
                    == ParameterKey {
                        processor,
                        parameter,
                    }
            })
            .filter(|spec| spec.accepts(value, 0))
            .ok_or(CompileError::BindingKind { node })?;
        spec.initial = value;
    }
    if optimized {
        storage::optimize(&mut builder.ops, &mut builder.layouts);
    }
    let audio_bytes = builder.layouts.iter().try_fold(0usize, |total, layout| {
        layout
            .channels
            .checked_mul(layout.capacity_frames)
            .and_then(|samples| samples.checked_mul(size_of::<S>()))
            .and_then(|bytes| total.checked_add(bytes))
            .ok_or(BufferError::SizeOverflow)
    })?;
    let arena = BufferArena::new(&builder.layouts, config.audio_byte_budget)?;
    let specs = plan::prepare_operations(builder.ops, &arena)?;
    let stats = CompileStats {
        node_count: graph.nodes().len(),
        edge_count: graph.edges().len(),
        operation_count: specs.len(),
        slot_count: builder.layouts.len(),
        audio_bytes,
        fused_operation_count: specs.iter().filter(|spec| spec.fused.is_some()).count(),
        mix_operation_count: specs
            .iter()
            .filter(|spec| matches!(spec.fused, Some(crate::runtime::FusedOpSpec::Mix { .. })))
            .count(),
        in_place_count: specs
            .iter()
            .filter(|spec| spec.io.mode() == crate::buffer::IoMode::InPlace)
            .count(),
    };
    let resources = RtResources::new(builder.instances)?;
    let (control, parameters) = parameter_channel(
        builder.params,
        config.plan_revision,
        config.timeline_epoch,
        config.control_capacity,
        config.control_horizon_frames,
    )?;
    let plan =
        ExecutionPlan::prepare_compiled_inner(arena, specs, &resources, &parameters, cfg, host)
            .map_err(|error| match error {
                RuntimeError::SignalsRequireHost => CompileError::SignalsRequireHost,
                RuntimeError::Signal(error) => CompileError::Signal(error),
                error => CompileError::Runtime(error),
            })?;
    let engine = Engine::new(plan, resources, parameters)?;
    Ok(CompiledGraph {
        engine,
        control,
        bindings: mapping,
        stats,
    })
}
