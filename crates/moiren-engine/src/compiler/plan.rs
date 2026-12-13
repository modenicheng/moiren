//! Lower logical topology to a schedule with explicit signal reads and writes.
use moiren_core::{
    graph::{GraphError, LogicalGraph, NodeId, NodeKind, PortKind, SendTap},
    protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId},
};
use std::{collections::BTreeMap, sync::Arc};

use super::{
    CompileError, CompiledBindings, NodeBindings, StripParameterKeys,
    bindings::{Binding, BoundIo, DynamicsBinding},
    send::Send,
};
use crate::{
    buffer::{BufferArena, BufferError, BufferSlotLayout, PortAccess},
    control::ParamSpec,
    processor::{
        Bus, ChannelMapper, ChannelMapperSettings, Compressor, Delay, Ducker, DynamicsPublishers,
        Eq, Expander, Gain, Gate, Limiter, Pan, PassThrough, RtProcessor, plugin::SilentPlugin,
    },
    runtime::{CompiledOpSpec, FusedMixInputSpec, FusedOpSpec, ProcessorInstance, RuntimeError},
    sample::ProcessingSample,
};

pub(super) struct DraftOp {
    pub(super) processor: ProcessorId,
    pub(super) reads: Vec<(u16, usize)>,
    pub(super) outputs: Vec<(u16, usize)>,
    pub(super) fused: Option<FusedOpSpec>,
    pub(super) in_place_candidate: bool,
    pub(super) in_place: bool,
}
pub(super) struct Builder<S: ProcessingSample> {
    frames: usize,
    processing_sr: f64,
    pub(super) layouts: Vec<BufferSlotLayout>,
    pub(super) instances: Vec<ProcessorInstance<S>>,
    pub(super) params: Vec<ParamSpec>,
    pub(super) ops: Vec<DraftOp>,
}
impl<S: ProcessingSample> Builder<S> {
    fn slot(&mut self, channels: usize) -> usize {
        let slot = self.layouts.len();
        self.layouts.push(BufferSlotLayout {
            channels,
            capacity_frames: self.frames,
        });
        slot
    }

    fn strip(
        &mut self,
        source: usize,
        channels: usize,
        config: crate::processor::StripConfig,
        include_gain: bool,
    ) -> Result<(usize, StripParameterKeys), CompileError> {
        let slot = self.slot(channels);
        let strip = crate::processor::builtin::ChannelStrip { channels, config };
        let processor = self.processor(strip)?;
        let specs = crate::processor::builtin::ChannelStrip::parameters(
            processor,
            channels,
            config,
            include_gain,
        );
        let key = |parameter: ParameterId| ParameterKey {
            processor,
            parameter,
        };
        let keys = StripParameterKeys {
            gain: include_gain.then(|| key(crate::processor::builtin::ChannelStrip::GAIN)),
            balance: key(crate::processor::builtin::ChannelStrip::BALANCE),
            mode: key(crate::processor::builtin::ChannelStrip::MODE),
            effective_mute: key(crate::processor::builtin::ChannelStrip::EFFECTIVE_MUTE),
        };
        self.params.extend(specs);
        self.ops.push(DraftOp {
            processor,
            reads: vec![(0, source)],
            outputs: vec![(0, slot)],
            fused: None,
            in_place_candidate: false,
            in_place: false,
        });
        Ok((slot, keys))
    }
    pub(super) fn processor(
        &mut self,
        processor: impl RtProcessor<S> + 'static,
    ) -> Result<ProcessorId, CompileError> {
        let id = self.reserved_id()?;
        self.instances.push(ProcessorInstance::new(id, processor));
        Ok(id)
    }

    fn reuse_processor(
        &mut self,
        node: NodeId,
        basis: &crate::runtime::PlanSnapshot,
        previous: ProcessorId,
        initials: &[(ParameterId, ParamValue)],
    ) -> Result<ProcessorId, CompileError> {
        let id = self.reserved_id()?;
        let (instance, mut parameters) = basis
            .reserve_processor(previous, id)
            .map_err(|_| CompileError::BindingKind { node })?;
        for spec in &mut parameters {
            if let Some(&(_, value)) = initials
                .iter()
                .find(|&&(parameter, _)| parameter == spec.key.parameter)
                && spec.accepts(value, 0)
            {
                spec.initial = value;
            }
        }
        self.instances.push(instance);
        self.params.extend(parameters);
        Ok(id)
    }

    /// Reserve the next runtime id without committing its instance: a fixed
    /// schema needs the id before its kernel can be prepared.
    fn reserved_id(&self) -> Result<ProcessorId, CompileError> {
        Ok(ProcessorId(
            u64::try_from(self.instances.len()).map_err(|_| CompileError::TooManyProcessors)?,
        ))
    }

    /// Commit a prepared kernel together with the plan-local parameter schema
    /// that [`Builder::reserved_id`] parametrized. Nothing else may reserve an
    /// id in between, so the schema keys cannot desynchronize from the
    /// instance they describe.
    fn prepared(
        &mut self,
        kernel: impl RtProcessor<S> + 'static,
        specs: impl IntoIterator<Item = ParamSpec>,
    ) -> Result<ProcessorId, CompileError> {
        let id = self.reserved_id()?;
        let specs: Vec<_> = specs.into_iter().collect();
        debug_assert!(specs.iter().all(|spec| spec.key.processor == id));
        self.instances.push(ProcessorInstance::new(id, kernel));
        self.params.extend(specs);
        Ok(id)
    }

    /// Single source for "the storage optimizer may fold this op in place at
    /// last use": the op's own kernel declares both transports equivalent.
    fn transport_interchangeable(&self, id: ProcessorId) -> bool {
        self.instances
            .get(usize::try_from(id.0).unwrap_or(usize::MAX))
            .is_some_and(|instance| instance.transport_interchangeable())
    }
    fn node_processor(
        &mut self,
        node: NodeId,
        kind: NodeKind,
        channels: usize,
        input_channels: usize,
        work_point: Option<crate::processor::builtin::PointPublisher>,
        binding: Option<Binding<S>>,
    ) -> Result<ProcessorId, CompileError> {
        Ok(match kind {
            NodeKind::Source | NodeKind::Sink | NodeKind::MediaPlaylist => match binding {
                Some(Binding::Io(processor)) => self.processor(BoundIo(processor))?,
                Some(Binding::ReusedIo(basis, previous)) => {
                    self.reuse_processor(node, &basis, previous, &[])?
                }
                _ => return Err(CompileError::MissingBinding { node }),
            },
            NodeKind::Gain => {
                let initial = if let Some(Binding::Gain(initial)) = binding {
                    initial
                } else {
                    1.0
                };
                let processor = self.processor(Gain)?;
                self.params.push(Gain::parameter(processor, initial));
                processor
            }
            NodeKind::Pan => {
                let (position, mono, swap) = if let Some(Binding::Pan {
                    position,
                    mono,
                    swap,
                }) = binding
                {
                    (position, mono, swap)
                } else {
                    (0.0, false, false)
                };
                let processor = self.processor(Pan)?;
                self.params
                    .extend(Pan::parameters(processor, position, mono, swap));
                processor
            }
            NodeKind::Compressor => {
                let (settings, signals) =
                    if let Some(Binding::Compressor(settings, signals)) = binding {
                        (settings, signals)
                    } else {
                        (Default::default(), None)
                    };
                let (kernel, specs) = Compressor::prepare(channels, self.reserved_id()?, settings)
                    .map_err(RuntimeError::from)?;
                let kernel = match signals {
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: Some(source),
                    }) => Compressor::with_signals(
                        channels,
                        DynamicsPublishers {
                            reduction,
                            effective_source: source,
                        },
                    ),
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: None,
                    }) => Compressor::with_signal(channels, reduction),
                    None => kernel,
                };
                self.prepared(kernel.with_point(work_point), specs)?
            }
            NodeKind::Eq => {
                let settings = match binding {
                    Some(Binding::Eq(settings)) => settings,
                    _ => Default::default(),
                };
                let (kernel, specs) = Eq::prepare(channels, self.reserved_id()?, &settings)
                    .map_err(RuntimeError::from)?;
                self.prepared(kernel, specs)?
            }
            NodeKind::Ducker => {
                let (settings, signals) = match binding {
                    Some(Binding::Ducker(settings, signals)) => (settings, signals),
                    _ => (Default::default(), None),
                };
                let (kernel, specs) = Ducker::prepare(channels, self.reserved_id()?, settings)
                    .map_err(RuntimeError::from)?;
                let kernel = match signals {
                    Some((publishers, detector_level)) => {
                        kernel.with_signals(publishers, detector_level)
                    }
                    None => kernel,
                };
                self.prepared(kernel.with_point(work_point), specs)?
            }
            NodeKind::Expander => {
                let (settings, signals) = match binding {
                    Some(Binding::Expander(settings, signals)) => (settings, signals),
                    _ => (Default::default(), None),
                };
                let (kernel, specs) = Expander::prepare(channels, self.reserved_id()?, settings)
                    .map_err(RuntimeError::from)?;
                let kernel = match signals {
                    Some(publishers) => Expander::with_signals(channels, publishers),
                    None => kernel,
                };
                self.prepared(kernel.with_point(work_point), specs)?
            }
            NodeKind::Gate => {
                let (settings, signals) = match binding {
                    Some(Binding::Gate(settings, signals)) => (settings, signals),
                    _ => (Default::default(), None),
                };
                let (kernel, specs) = Gate::prepare(channels, self.reserved_id()?, settings)
                    .map_err(RuntimeError::from)?;
                let kernel = match signals {
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: Some(source),
                    }) => Gate::with_signals(
                        channels,
                        DynamicsPublishers {
                            reduction,
                            effective_source: source,
                        },
                    ),
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: None,
                    }) => Gate::with_signal(channels, reduction),
                    None => kernel,
                };
                self.prepared(kernel.with_point(work_point), specs)?
            }
            NodeKind::Limiter => {
                let (settings, signals) = match binding {
                    Some(Binding::Limiter(settings, signals)) => (settings, signals),
                    _ => (Default::default(), None),
                };
                let (kernel, specs) = Limiter::prepare(channels, self.reserved_id()?, settings)
                    .map_err(RuntimeError::from)?;
                let kernel = match signals {
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: Some(source),
                    }) => Limiter::with_signals(
                        channels,
                        DynamicsPublishers {
                            reduction,
                            effective_source: source,
                        },
                    ),
                    Some(DynamicsBinding {
                        reduction,
                        effective_source: None,
                    }) => Limiter::with_signal(channels, reduction),
                    None => kernel,
                };
                self.prepared(kernel.with_point(work_point), specs)?
            }
            NodeKind::Delay => {
                let settings = match binding {
                    Some(Binding::Delay(settings)) => settings,
                    _ => Default::default(),
                };
                let (kernel, specs) =
                    Delay::prepare(channels, settings, self.processing_sr, self.reserved_id()?)
                        .map_err(|_| CompileError::BindingKind { node })?;
                self.prepared(kernel, specs)?
            }
            NodeKind::ChannelMapper => self.processor(
                ChannelMapper::with_layout(
                    input_channels,
                    channels,
                    match binding {
                        Some(Binding::ChannelMapper(settings)) => settings,
                        _ => ChannelMapperSettings::default(),
                    },
                )
                .map_err(|_| CompileError::BindingKind { node })?,
            )?,
            NodeKind::Recorder | NodeKind::Meter | NodeKind::SpectrumAnalyzer => {
                if !matches!(binding, Some(Binding::Unmanaged(_))) {
                    return Err(CompileError::MissingBinding { node });
                }
                self.processor(PassThrough)?
            }
            NodeKind::ChannelSplitter => self.processor(
                crate::processor::builtin::ChannelSplitter::new(channels)
                    .ok_or(CompileError::BindingKind { node })?,
            )?,
            NodeKind::Plugin => match binding {
                Some(Binding::Plugin(processor)) => {
                    let specs = processor.specs(self.reserved_id()?);
                    self.prepared(processor, specs)?
                }
                Some(Binding::ReusedPlugin {
                    basis,
                    previous,
                    initials,
                    ..
                }) => self.reuse_processor(node, &basis, previous, &initials)?,
                Some(Binding::SilentPlugin(_)) => self.processor(SilentPlugin)?,
                _ => return Err(CompileError::MissingBinding { node }),
            },
            NodeKind::Bus => self.processor(Bus)?,
        })
    }
}

pub(super) fn build<S: ProcessingSample>(
    graph: &LogicalGraph,
    bindings: &mut NodeBindings<S>,
    frames: usize,
    processing_sr: f64,
    optimized: bool,
) -> Result<(Builder<S>, CompiledBindings), CompileError> {
    let incoming: BTreeMap<_, _> = graph.edges().iter().map(|e| (e.dst_port(), e)).collect();
    let mut outputs = BTreeMap::new();
    let mut pre_fader = BTreeMap::new();
    let mut mapping = CompiledBindings {
        nodes: BTreeMap::new(),
        observers: BTreeMap::new(),
        edges: BTreeMap::new(),
        plugin_faults: BTreeMap::new(),
        plugin_init_failures: BTreeMap::new(),
        strips: BTreeMap::new(),
    };
    let mut builder = Builder {
        frames,
        processing_sr,
        layouts: Vec::new(),
        instances: Vec::new(),
        params: Vec::new(),
        ops: Vec::new(),
    };
    for id in graph.topological_order()? {
        let node = graph.get_node(id)?;
        let strip = bindings.strips.get(&id).copied();
        let mut reads = Vec::with_capacity(node.inputs().len());
        let use_mix = optimized
            && node.kind() == NodeKind::Bus
            && !node
                .inputs()
                .iter()
                .any(|port| bindings.has_input_observers(port.id()));
        let mut mix_inputs = Vec::new();
        for (index, port) in node.inputs().iter().enumerate() {
            // An unconnected Bus input contributes zero. A fused mix does not
            // need to materialize that silence; observed inputs use the fallback.
            if use_mix && !incoming.contains_key(&port.id()) {
                continue;
            }
            let port_index = u16::try_from(index).map_err(|_| GraphError::TooManyPorts)?;
            // An unconnected sidechain carries no stream: no slot for the
            // processor and no entry in `reads`, whose presence is how a
            // kernel detects a wired sidechain. An input observer still gets
            // its own dedicated silence slot, never written by any op.
            if port.kind() == PortKind::Sidechain && !incoming.contains_key(&port.id()) {
                if let Some(observers) = bindings.take_input_observers(port.id()) {
                    let slot = builder.slot(port.channels());
                    for observer in observers {
                        super::observers::push(&mut builder, observer, slot)?;
                    }
                }
                continue;
            }
            let slot = if let Some(edge) = incoming.get(&port.id()) {
                let source = if edge.params().tap == SendTap::PreFader {
                    pre_fader[&edge.src_port()]
                } else {
                    outputs[&edge.src_port()]
                };
                // A connected sidechain adopts the source stream's actual
                // width — the port's own `channels()` is only the nominal.
                // For a Main port core validation pins both to the same value.
                let channels = if port.kind() == PortKind::Sidechain {
                    graph.get_port(edge.src_port())?.channels()
                } else {
                    port.channels()
                };
                let send = Send { channels };
                let processor = builder.processor(send)?;
                let (specs, keys) = Send::parameters(processor, channels, *edge.params());
                builder.params.extend(specs);
                mapping.edges.insert(edge.id(), keys);
                if use_mix {
                    mix_inputs.push(FusedMixInputSpec {
                        processor,
                        port: port_index,
                    });
                    source
                } else {
                    let slot = builder.slot(channels);
                    builder.ops.push(DraftOp {
                        processor,
                        reads: vec![(0, source)],
                        outputs: vec![(0, slot)],
                        fused: None,
                        in_place_candidate: false,
                        in_place: false,
                    });
                    slot
                }
            } else {
                // Dedicated initialized silence. No operation ever writes here.
                builder.slot(port.channels())
            };
            let slot = if node.kind() == NodeKind::Sink
                && let Some(config) = strip
            {
                let (slot, keys) = builder.strip(slot, node.channels(), config, true)?;
                mapping.strips.entry(id).or_default().push(keys);
                slot
            } else {
                slot
            };
            reads.push((port_index, slot));
            if let Some(observers) = bindings.take_input_observers(port.id()) {
                for observer in observers {
                    super::observers::push(&mut builder, observer, slot)?;
                }
            }
        }
        let mut binding = bindings.take(id);
        match &mut binding {
            Some(Binding::Plugin(processor)) => {
                mapping.plugin_faults.insert(id, processor.fault_counter());
            }
            Some(Binding::ReusedPlugin { faults, .. }) => {
                mapping.plugin_faults.insert(id, Arc::clone(faults));
            }
            Some(Binding::SilentPlugin(failure)) => {
                if let Some(error) = failure.take() {
                    mapping.plugin_init_failures.insert(id, error);
                }
            }
            _ => {}
        }
        let (binding, observer) = match binding {
            Some(Binding::Observed(kind, observer)) => {
                (Some(Binding::Unmanaged(kind)), Some(observer))
            }
            binding => (binding, None),
        };
        let processor = builder.node_processor(
            id,
            node.kind(),
            node.channels(),
            node.inputs().first().map_or(0, |port| port.channels()),
            bindings.work_points.remove(&id),
            binding,
        )?;
        if node.kind() == NodeKind::Gain {
            pre_fader.insert(node.outputs()[0].id(), reads[0].1);
        }
        mapping.nodes.insert(id, processor);
        let writes: Vec<_> = node
            .outputs()
            .iter()
            .enumerate()
            .map(|(index, port)| {
                let slot = builder.slot(port.channels());
                outputs.insert(port.id(), slot);
                (index as u16, slot)
            })
            .collect();
        builder.ops.push(DraftOp {
            processor,
            reads,
            outputs: writes.clone(),
            fused: if use_mix {
                // Fusion only fires on Bus nodes, whose inputs are all Main
                // ports, so counting every port as a mix input is safe; no
                // sidechain input can be absent from `reads`.
                Some(FusedOpSpec::Mix {
                    inputs: mix_inputs.into_boxed_slice(),
                    input_count: node.inputs().len(),
                })
            } else {
                None
            },
            in_place_candidate: !use_mix && builder.transport_interchangeable(processor),
            in_place: false,
        });
        // A strip is a node control shared across its output streams, but each
        // stream retains its own width and pre-fader tap (never a NodeId alias).
        for ((_, raw), port) in writes.into_iter().zip(node.outputs()) {
            if let Some(config) = strip {
                // PRE keeps the monitoring transform at unity gain.
                let (before, pre) = builder.strip(
                    raw,
                    port.channels(),
                    crate::processor::StripConfig { gain: 1., ..config },
                    false,
                )?;
                pre_fader.insert(port.id(), before);
                let (after, post) = builder.strip(raw, port.channels(), config, true)?;
                outputs.insert(port.id(), after);
                mapping.strips.entry(id).or_default().extend([pre, post]);
            }
        }
        for port in node.outputs() {
            let Some(observers) = bindings.take_observers(port.id()) else {
                continue;
            };
            let slot = outputs[&port.id()];
            for observer in observers {
                super::observers::push(&mut builder, observer, slot)?;
            }
        }
        if let Some(observer) = observer {
            let port = node
                .outputs()
                .first()
                .ok_or(CompileError::BindingKind { node: id })?;
            let processor = super::observers::push(&mut builder, observer, outputs[&port.id()])?;
            mapping.observers.insert(id, processor);
        }
    }
    Ok((builder, mapping))
}

pub(super) fn prepare_operations<S: ProcessingSample>(
    ops: Vec<DraftOp>,
    arena: &BufferArena<S>,
) -> Result<Vec<CompiledOpSpec>, BufferError> {
    ops.into_iter()
        .map(|op| {
            let access = if op.in_place {
                let (input, input_slot) = op.reads[0];
                let (output, output_slot) = op.outputs[0];
                debug_assert_eq!(input_slot, output_slot);
                vec![PortAccess::InPlace {
                    input,
                    output,
                    slot: arena.slot(input_slot).expect("compiler allocated slot"),
                }]
            } else {
                let mut access: Vec<_> = op
                    .reads
                    .into_iter()
                    .map(|(port, slot)| PortAccess::Read {
                        port,
                        slot: arena.slot(slot).expect("compiler allocated slot"),
                    })
                    .collect();
                for (port, slot) in op.outputs {
                    access.push(PortAccess::Write {
                        port,
                        slot: arena.slot(slot).expect("compiler allocated slot"),
                    });
                }
                access
            };
            let io = arena.prepare_io(&access)?;
            let processor = op.processor;
            Ok(CompiledOpSpec {
                processor,
                io,
                fused: op.fused,
            })
        })
        .collect::<Result<Vec<_>, BufferError>>()
}
