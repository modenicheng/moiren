use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::AtomicU64,
        mpsc::{Receiver, SyncSender},
    },
    thread,
};

use moiren_core::{
    graph::{EdgeId, LogicalGraph, NodeId, NodeKind},
    protocol::{ParamValue, ParameterId, ProcessorId},
};

use super::{
    BackendError, BackendOwner, CancellationToken, CompileReason, Diagnostic, EngineBackend,
    EngineProject, FaultReason, HostConfig, NodeConfig, ParameterTarget, PrepareMode,
    PrepareRequest, PreparedBackend, SendParameter, Shared, StripParameter,
    signals::{PreparedReaders, ReductionKind},
};
use crate::{
    compiler::{self, CompileConfig, CompiledBindings, CompiledUpdate, NodeBindings},
    processor::{
        Compressor, Delay, Ducker, DynamicsPublishers, Eq, Expander, Gain, Gate, Limiter, Pan,
        PluginProcessor, builtin::ChannelStrip, plugin::reconcile_plugin_buses,
    },
    runtime::{PlanControlPort, PlanSnapshot},
    sample::ProcessingSample,
    spectrum::SignalSpectrumAnalyzer,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Basis {
    pub graph: u64,
    pub owner: u64,
    pub resources: u64,
    pub active_plan: u64,
    pub parameter_intent: u64,
}
pub(crate) struct PrepareJob {
    pub basis: Basis,
    pub plan_revision: u64,
    pub epoch: u64,
    pub project: EngineProject,
    pub reuse: Vec<(NodeId, ProcessorId)>,
    pub plugin_reuse: BTreeMap<NodeId, (ProcessorId, Arc<AtomicU64>)>,
    pub edge_reuse: Vec<(EdgeId, ProcessorId)>,
    pub initial_parameters: Vec<ParameterTarget>,
    pub observer_reuse: Vec<(NodeId, ProcessorId)>,
    pub active: Option<PlanSnapshot>,
    pub signals: Option<moiren_signal::HostControl>,
    pub cancel: CancellationToken,
}
pub(crate) struct Initial<S: ProcessingSample> {
    pub owner: Box<dyn BackendOwner<S>>,
    pub plans: PlanControlPort<S>,
    pub control: crate::control::ControlPort,
    pub bindings: CompiledBindings,
    pub snapshot: PlanSnapshot,
    pub signals: moiren_signal::HostControl,
    pub readers: PreparedReaders,
    pub owner_generation: u64,
}
pub(crate) enum Ready<S: ProcessingSample> {
    Initial(Initial<S>),
    Update {
        update: CompiledUpdate<S>,
        readers: PreparedReaders,
    },
}
pub(crate) struct Completion<S: ProcessingSample> {
    pub basis: Basis,
    pub project: EngineProject,
    pub result: Result<Ready<S>, Diagnostic>,
}

pub(crate) fn spawn<S: ProcessingSample>(
    config: HostConfig,
    shared: Arc<Shared>,
    backend: Arc<dyn EngineBackend<S>>,
    jobs: Receiver<PrepareJob>,
    completed: SyncSender<Completion<S>>,
) -> std::io::Result<thread::JoinHandle<()>> {
    let thread_guard = crate::threads::register_thread(
        "moiren-host-prepare",
        crate::threads::ThreadClass::Control,
    );
    thread::Builder::new()
        .name("moiren-host-prepare".into())
        .spawn(move || {
            thread_guard.enter();
            while let Ok(job) = jobs.recv() {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    prepare(&config, &shared, backend.as_ref(), &job)
                }))
                .unwrap_or_else(|_| Err(Diagnostic::Fault(FaultReason::PreparationPanicked)));
                let PrepareJob {
                    basis,
                    project,
                    active,
                    signals,
                    cancel,
                    ..
                } = job;
                drop(active);
                drop(signals);
                drop(cancel);
                if completed
                    .send(Completion {
                        basis,
                        project,
                        result,
                    })
                    .is_err()
                {
                    break;
                }
                shared.notify();
            }
        })
}

fn prepare<S: ProcessingSample>(
    config: &HostConfig,
    shared: &Shared,
    backend: &dyn EngineBackend<S>,
    job: &PrepareJob,
) -> Result<Ready<S>, Diagnostic> {
    let fail = |error| Diagnostic::Backend(error);
    if job.cancel.is_cancelled() {
        return Err(fail(BackendError::Cancelled));
    }
    let (signals, rt_host) = acquire_signal_host(config, shared, job)?;
    let mut readers = PreparedReaders::default();
    let mut prepared = prepare_backend(backend, job, &signals)?;
    if job.cancel.is_cancelled() {
        return Err(fail(BackendError::Cancelled));
    }
    bind_host_processors(shared, job, &signals, &mut prepared.bindings, &mut readers)?;
    let inputs = CompileInputs {
        graph: apply_edge_parameters(job)?,
        backend: prepared,
        config: job
            .project
            .processing
            .compile_config(job.plan_revision, job.epoch),
        signals,
        rt_host,
        readers,
    };
    if let Some(basis) = &job.active {
        compile_update_ready(job, basis, inputs)
    } else {
        compile_initial_ready(config, job, inputs)
    }
}

/// Inputs of the compile phase: the intent-adjusted graph, the backend's
/// bindings and transport, the compilation identity, the signal host halves
/// and the observer readers accumulated by the earlier phases.
struct CompileInputs<S: ProcessingSample> {
    graph: LogicalGraph,
    backend: PreparedBackend<S>,
    config: CompileConfig,
    signals: moiren_signal::HostControl,
    rt_host: Option<moiren_signal::RtHost>,
    readers: PreparedReaders,
}

/// Signal-host phase: an owner-carried host is reused, otherwise a fresh bus
/// host is created. The runtime half is present only when this worker created
/// it, because only initial preparations attach the RT pump.
fn acquire_signal_host(
    config: &HostConfig,
    shared: &Shared,
    job: &PrepareJob,
) -> Result<(moiren_signal::HostControl, Option<moiren_signal::RtHost>), Diagnostic> {
    match &job.signals {
        Some(signals) => Ok((signals.clone(), None)),
        None => {
            let (signals, rt_host) = shared
                .signals
                .create_host(job.basis.owner, config.signal_bindings)
                .map_err(Diagnostic::Backend)?;
            Ok((signals, Some(rt_host)))
        }
    }
}

/// Backend phase: the transport-owning backend resolves IO and observers for
/// the requested mode. It never compiles the logical graph.
fn prepare_backend<S: ProcessingSample>(
    backend: &dyn EngineBackend<S>,
    job: &PrepareJob,
    signals: &moiren_signal::HostControl,
) -> Result<PreparedBackend<S>, Diagnostic> {
    let mode = if job.active.is_some() {
        PrepareMode::Update
    } else {
        PrepareMode::Initial
    };
    backend
        .prepare(
            PrepareRequest {
                project: &job.project,
                mode,
                reuse: &job.reuse,
                graph_revision: job.basis.graph,
                owner_generation: job.basis.owner,
                resource_generation: job.basis.resources,
                signal_host: signals,
            },
            &job.cancel,
        )
        .map_err(Diagnostic::Backend)
}

/// Node-binding phase: strips, one dispatch per node configuration (with
/// recorded intent applied through each kernel's `resolve*` entry point),
/// and the level-meter signal bindings.
fn bind_host_processors<S: ProcessingSample>(
    shared: &Shared,
    job: &PrepareJob,
    signals: &moiren_signal::HostControl,
    bindings: &mut NodeBindings<S>,
    readers: &mut PreparedReaders,
) -> Result<(), Diagnostic> {
    for (&node, config) in &job.project.strips {
        // Recorded strip parameter intent overrides the configuration's
        // defaults, so a recompile keeps live values instead of snapping back.
        let channels = job.project.strip_width(node).unwrap_or(2);
        let intent = |parameter, fallback| {
            let strip = match parameter {
                ChannelStrip::GAIN => StripParameter::Gain,
                ChannelStrip::BALANCE => StripParameter::Balance,
                ChannelStrip::MODE => StripParameter::Mode,
                _ => StripParameter::EffectiveMute,
            };
            job.project
                .parameters
                .iter()
                .find(|value| {
                    value.target
                        == ParameterTarget::Strip {
                            node,
                            parameter: strip,
                        }
                })
                .map_or(fallback, |value| value.value)
        };
        let config = ChannelStrip::resolve(*config, channels, intent);
        bindings.bind_strip(node, config);
    }
    for (&node, configuration) in &job.project.nodes {
        if matches!(
            configuration,
            NodeConfig::Input(_) | NodeConfig::Output(_) | NodeConfig::Bus
        ) {
            continue;
        }
        if bindings.contains_node(node) {
            return Err(Diagnostic::Fault(FaultReason::BackendBoundHostProcessor));
        }
        // One intent lookup per parameter id: recorded node parameters
        // override the configuration's default initial values. The kernels'
        // own `resolve*` entry points apply it, so the settings-to-parameter
        // mapping lives with each processor instead of here.
        let initial = |parameter, fallback| {
            job.project
                .parameters
                .iter()
                .find(|value| value.target == ParameterTarget::Node { node, parameter })
                .map_or(fallback, |value| value.value)
        };
        let bind_analyzer = || {
            let logical = job
                .project
                .graph
                .get_node(node)
                .map_err(|error| Diagnostic::Compile(CompileReason::Graph(error)))?;
            let output = logical.outputs().first().expect("validated IO port");
            let settings = configuration
                .spectrum_settings()
                .expect("spectrum publisher");
            let publisher = shared
                .signals
                .prepare_spectrum(node, output.channels(), settings, signals)
                .map_err(Diagnostic::Backend)?;
            let analyzer = SignalSpectrumAnalyzer::new(output.channels(), settings, publisher)
                .map_err(|error| Diagnostic::Compile(CompileReason::Spectrum(error)))?;
            Ok::<_, Diagnostic>((output.id(), analyzer))
        };
        let result = match configuration {
            NodeConfig::Gain { initial: value } => {
                bindings.bind_gain(node, Gain::resolve_level(*value, initial))
            }
            NodeConfig::Pan { initial: value } => {
                let (position, mono, swap) = Pan::resolve(*value, false, false, initial);
                bindings.bind_pan_with_stereo(node, position, mono, swap)
            }
            NodeConfig::Compressor(settings) => {
                let settings = Compressor::resolve_settings(*settings, initial);
                let publishers = prepare_dynamics_publishers(
                    shared,
                    bindings,
                    node,
                    ReductionKind::Compressor,
                    signals,
                )
                .map_err(Diagnostic::Backend)?;
                bindings.bind_compressor_with_signals(node, settings, publishers)
            }
            NodeConfig::Eq(settings) => {
                // Observe the EQ's own post-strip output without inserting
                // an analyzer node or changing the signal route.
                let (output, analyzer) = bind_analyzer()?;
                bindings
                    .bind_eq(node, Eq::resolve_settings(settings, initial))
                    .and_then(|()| bindings.observe_output(output, analyzer))
            }
            NodeConfig::Ducker(settings) => {
                let settings = Ducker::resolve_settings(*settings, initial);
                let publishers = prepare_dynamics_publishers(
                    shared,
                    bindings,
                    node,
                    ReductionKind::Ducker,
                    signals,
                )
                .map_err(Diagnostic::Backend)?;
                let detector_level = shared
                    .signals
                    .prepare_detector_level(node, publishers.reduction.erase().key(), signals)
                    .map_err(Diagnostic::Backend)?;
                bindings.bind_ducker_with_signals(node, settings, publishers, detector_level)
            }
            NodeConfig::Gate(settings) => {
                let settings = Gate::resolve_settings(*settings, initial);
                let publishers = prepare_dynamics_publishers(
                    shared,
                    bindings,
                    node,
                    ReductionKind::Gate,
                    signals,
                )
                .map_err(Diagnostic::Backend)?;
                bindings.bind_gate_with_signals(node, settings, publishers)
            }
            NodeConfig::Expander(settings) => {
                let settings = Expander::resolve_settings(*settings, initial);
                let publishers = prepare_dynamics_publishers(
                    shared,
                    bindings,
                    node,
                    ReductionKind::Expander,
                    signals,
                )
                .map_err(Diagnostic::Backend)?;
                bindings.bind_expander_with_signals(node, settings, publishers)
            }
            NodeConfig::Limiter(settings) => {
                let settings = Limiter::resolve_settings(*settings, initial);
                let publishers = prepare_dynamics_publishers(
                    shared,
                    bindings,
                    node,
                    ReductionKind::Limiter,
                    signals,
                )
                .map_err(Diagnostic::Backend)?;
                bindings.bind_limiter_with_signals(node, settings, publishers)
            }
            NodeConfig::Delay(settings) => {
                bindings.bind_delay(node, Delay::resolve_settings(*settings, initial))
            }
            NodeConfig::ChannelMapper(settings) => {
                bindings.bind_channel_mapper(node, settings.clone())
            }
            NodeConfig::Recorder(settings) => bindings
                .bind_recorder(
                    node,
                    job.project
                        .graph
                        .get_node(node)
                        .map_err(|error| Diagnostic::Compile(CompileReason::Graph(error)))?
                        .channels(),
                    *settings,
                )
                .map(|reader| {
                    readers.recorders.insert(node, Some(reader));
                }),
            NodeConfig::MediaPlaylist(settings) => {
                if job.reuse.iter().any(|&(reused, _)| reused == node) {
                    // A compatible update rebinds this node to the active
                    // plan's media source, so a fresh ring here would orphan
                    // the queued audio and the hub endpoint. Keep both.
                    readers.media.insert(node, None);
                    Ok(())
                } else {
                    let channels = job
                        .project
                        .graph
                        .get_node(node)
                        .map_err(|error| Diagnostic::Compile(CompileReason::Graph(error)))?
                        .channels();
                    bindings
                        .bind_media_source(node, channels, *settings)
                        .map(|feed| {
                            readers.media.insert(node, Some(feed));
                        })
                }
            }
            // Meter nodes pass audio through unmodified; their level signal is
            // published by `prepare_levels` at the configured window cadence.
            NodeConfig::Meter(_) => bindings.bind_unmanaged(node, NodeKind::Meter),
            NodeConfig::SpectrumAnalyzer(_) => {
                let (_, analyzer) = bind_analyzer()?;
                bindings.bind_spectrum(node, analyzer)
            }
            NodeConfig::ChannelSplitter => continue,
            NodeConfig::Plugin(settings) => {
                if let Some((previous, faults)) = job.plugin_reuse.get(&node) {
                    let basis = job
                        .active
                        .as_ref()
                        .expect("plugin reuse has an active plan");
                    let initials = settings
                        .parameters
                        .iter()
                        .filter_map(|spec| {
                            let parameter = ParameterId(spec.id);
                            job.initial_parameters
                                .contains(&ParameterTarget::Node { node, parameter })
                                .then(|| {
                                    (
                                        parameter,
                                        initial(parameter, ParamValue::Float(spec.default)),
                                    )
                                })
                        })
                        .collect();
                    bindings.bind_reused_plugin(
                        node,
                        basis.clone(),
                        *previous,
                        Arc::clone(faults),
                        initials,
                    )
                } else {
                    let engine = &job.project.processing.engine;
                    let constructed = if let Some(plugin_host) = &shared.plugin_host {
                        plugin_host
                            .instantiate(
                                node,
                                settings,
                                engine.processing_sr,
                                engine.max_block_frames,
                                &job.cancel,
                            )
                            .map(|prepared| {
                                PluginProcessor::<S>::from_prepared(
                                    prepared,
                                    engine.max_block_frames,
                                )
                            })
                    } else {
                        PluginProcessor::<S>::new(
                            settings,
                            engine.processing_sr,
                            engine.max_block_frames,
                        )
                    };
                    match constructed {
                        Ok(mut processor) => {
                            // R-10: the scanned settings carry the logical
                            // port truth; a live instance reporting a
                            // different bus layout would stage against ports
                            // the graph does not have. Fail through the
                            // existing silent-plugin presentation, dropping
                            // the freshly built processor to its `Drop`.
                            match reconcile_plugin_buses(
                                &settings.descriptor,
                                processor.instance_descriptor(),
                            ) {
                                Ok(()) => {
                                    processor.resolve_initials(initial);
                                    bindings.bind_plugin(node, processor)
                                }
                                Err(error) => {
                                    drop(processor);
                                    bindings.bind_silent_plugin(node, Some(error.to_string()))
                                }
                            }
                        }
                        Err(error) => bindings.bind_silent_plugin(node, Some(error.to_string())),
                    }
                }
            }
            NodeConfig::SilentPlugin => bindings.bind_silent_plugin(node, None),
            NodeConfig::Input(_) | NodeConfig::Output(_) | NodeConfig::Bus => continue,
        };
        result.map_err(|error| Diagnostic::Compile(CompileReason::Compile(error)))?;
    }
    shared
        .signals
        .prepare_levels(&job.project, signals, bindings)
        .map_err(Diagnostic::Backend)?;
    Ok(())
}

/// One dynamics node's paired publisher preparation (design 27, R-da): the
/// reduction topic keeps its frozen shape and the effective-source topic
/// rides alongside as an independent signal. Both enter the binding as one
/// `DynamicsPublishers`, so a signal-carrying dynamics node always publishes
/// both topics or neither — `activate` relies on that invariant when it
/// indexes the effective-source directory for every confirmed node.
/// The effective-source publisher attaches to the reduction publisher's
/// binding key because the lowering binds one operation's publishers under
/// exactly one key, and the frozen reduction entry is the sole key source.
fn prepare_dynamics_publishers<S: ProcessingSample>(
    shared: &Shared,
    bindings: &mut NodeBindings<S>,
    node: NodeId,
    kind: ReductionKind,
    signals: &moiren_signal::HostControl,
) -> Result<DynamicsPublishers, BackendError> {
    let reduction = shared.signals.prepare_reduction(node, kind, signals)?;
    let key = reduction.erase().key();
    let effective_source = shared
        .signals
        .prepare_effective_source(node, kind, key, signals)?;
    bindings.work_points.insert(
        node,
        shared
            .signals
            .prepare_work_point(node, kind, key, signals)?,
    );
    Ok(DynamicsPublishers {
        reduction,
        effective_source,
    })
}

/// Edge-writeback phase: recorded send intent is applied to a private graph
/// clone, so compilation sees the adjusted gains, pans and mutes without
/// mutating the project's own topology.
fn apply_edge_parameters(job: &PrepareJob) -> Result<LogicalGraph, Diagnostic> {
    let mut graph = job.project.graph.clone();
    for parameter in &job.project.parameters {
        if let ParameterTarget::Edge {
            edge,
            parameter: kind,
        } = parameter.target
        {
            let mut params = *graph
                .get_edge(edge)
                .map_err(|error| Diagnostic::Compile(CompileReason::Graph(error)))?
                .params();
            match (kind, parameter.value) {
                (SendParameter::Gain, value) => params.gain = float(value),
                (SendParameter::Pan, value) => params.pan = float(value),
                (SendParameter::Mute, ParamValue::Bool(value)) => params.mute = value,
                _ => unreachable!(),
            }
            graph
                .set_send_params(edge, params)
                .map_err(|error| Diagnostic::Compile(CompileReason::Graph(error)))?;
        }
    }
    Ok(graph)
}

/// Update-compile phase: binds observer reuse, compiles against the active
/// plan's basis so live state survives, and reclaims the reader slots of
/// observers whose transfer succeeded.
fn compile_update_ready<S: ProcessingSample>(
    job: &PrepareJob,
    basis: &PlanSnapshot,
    inputs: CompileInputs<S>,
) -> Result<Ready<S>, Diagnostic> {
    let CompileInputs {
        graph,
        backend: PreparedBackend {
            mut bindings,
            transport,
        },
        config: compile_config,
        signals,
        rt_host: _,
        mut readers,
    } = inputs;
    if transport.is_some() {
        return Err(Diagnostic::Fault(FaultReason::TransportReplacedOnUpdate));
    }
    for &(node, processor) in &job.observer_reuse {
        bindings
            .bind_observer_reuse(node, processor)
            .map_err(|error| Diagnostic::Compile(CompileReason::Compile(error)))?;
    }
    let mut update = compiler::compile_update_with_reuse(
        &graph,
        bindings,
        compile_config,
        basis,
        compiler::UpdateReuse {
            nodes: &job.reuse,
            edges: &job.edge_reuse,
        },
        Some(&signals),
    )
    .map_err(|error| Diagnostic::Compile(CompileReason::from(error)))?;
    let initial: Vec<_> = job
        .initial_parameters
        .iter()
        .flat_map(|&target| super::parameters::resolve_all(&update.bindings, target))
        .collect();
    update.plan = update.plan.with_initial_parameters(&initial);
    // Only a successfully validated observer transfer may keep its original
    // reader. Placeholder endpoints are reclaimed here, never on RT.
    for &(node, _) in &job.observer_reuse {
        if let Some(reader) = readers.recorders.get_mut(&node) {
            *reader = None;
        }
    }
    Ok(Ready::Update { update, readers })
}

/// Initial-compile phase: attaches the RT signal pump and the transport
/// owner to a freshly compiled engine and snapshots the published plan.
fn compile_initial_ready<S: ProcessingSample>(
    config: &HostConfig,
    job: &PrepareJob,
    inputs: CompileInputs<S>,
) -> Result<Ready<S>, Diagnostic> {
    let CompileInputs {
        graph,
        backend: PreparedBackend {
            bindings,
            transport,
        },
        config: compile_config,
        signals,
        rt_host,
        readers,
    } = inputs;
    let transport = transport.ok_or(Diagnostic::Fault(FaultReason::MissingInitialTransport))?;
    let mut compiled = compiler::compile_with_signals(&graph, bindings, compile_config, &signals)
        .map_err(|error| Diagnostic::Compile(CompileReason::Compile(error)))?;
    compiled
        .engine
        .attach_signal_host(rt_host.expect("initial signal owner"))
        .map_err(|error| Diagnostic::Compile(CompileReason::SignalAttach(error.error)))?;
    let plans = compiled
        .engine
        .enable_plan_switching(config.cleanup_capacity)
        .map_err(|error| Diagnostic::Compile(CompileReason::Swap(error)))?;
    let snapshot = compiled.engine.plan_snapshot();
    if job.cancel.is_cancelled() {
        return Err(Diagnostic::Backend(BackendError::Cancelled));
    }
    let owner = transport
        .attach(compiled.engine, &compiled.bindings, job.cancel.clone())
        .map_err(|failure| {
            drop(failure.engine);
            Diagnostic::Backend(failure.error)
        })?;
    Ok(Ready::Initial(Initial {
        owner,
        plans,
        control: compiled.control,
        bindings: compiled.bindings,
        snapshot,
        signals,
        readers,
        owner_generation: job.basis.owner,
    }))
}
fn float(value: ParamValue) -> f64 {
    match value {
        ParamValue::Float(value) => value,
        _ => unreachable!("validated float parameter"),
    }
}
