use super::*;
use crate::service::fault_causes::EditFailureKind;
use moiren_core::graph::PortKind;
use moiren_core::protocol::{ParamValue, ParameterId};
use moiren_engine::processor::{DuckerSettings, ExpanderSettings, GateSettings, LimiterSettings};

/// Why a project could not be prepared, and the node it points at — `None`
/// when the failure is genuinely graph-wide (settings, exports, topology
/// shape). Callers record this as a fault so a node-aimed cause lands on
/// that node's card and strip instead of the status bar.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparationFailure {
    pub node: Option<NodeId>,
    pub cause: String,
    /// The structured kind behind the cause when the site has one; the
    /// rejected-edit hint matches this instead of the cause text.
    pub(crate) kind: Option<EditFailureKind>,
}

impl PreparationFailure {
    fn graph_wide(cause: impl Into<String>) -> Self {
        Self {
            node: None,
            cause: cause.into(),
            kind: None,
        }
    }

    fn at(node: NodeId, cause: impl Into<String>) -> Self {
        Self {
            node: Some(node),
            cause: cause.into(),
            kind: None,
        }
    }

    /// A node-aimed failure whose cause carries a structured kind.
    fn at_with_kind(node: NodeId, kind: EditFailureKind, cause: impl Into<String>) -> Self {
        Self {
            node: Some(node),
            cause: cause.into(),
            kind: Some(kind),
        }
    }
}

/// The sink node that owns the native device clock: the lowest-id physical
/// render endpoint bound to a device and not bound to a virtual device. `None`
/// leaves the project paced by the single Engine realtime owner. Preparation
/// and the status bar's read-only clock panel share this one policy.
pub fn clock_master(
    graph: &moiren_core::graph::LogicalGraph,
    nodes: &[crate::service::GraphNodeState],
    exports: &[crate::service::ExportIntent],
) -> Option<NodeId> {
    graph
        .nodes()
        .iter()
        .filter(|n| n.kind() == NodeKind::Sink)
        .filter(|n| !exports.iter().any(|export| export.binding == Some(n.id())))
        .filter(|n| {
            nodes
                .iter()
                .find(|state| state.id == n.id())
                .is_some_and(|state| state.output_endpoint_id.is_some())
        })
        .map(|n| n.id())
        .min()
}

/// The live initial values one Gate node ships as `DesiredParameter`s
/// (design 27, S3b-2): the kernel's own named constants in table order,
/// then the shared sidechain front resolved against `DynamicsProcessor::Gate`.
fn gate_values(settings: &GateSettings) -> Vec<(ParameterId, ParamValue)> {
    use moiren_engine::processor::Gate;
    [
        (Gate::THRESHOLD, ParamValue::Float(settings.threshold_db)),
        (Gate::ATTACK, ParamValue::Float(settings.attack_ms)),
        (Gate::RELEASE, ParamValue::Float(settings.release_ms)),
        (Gate::HOLD, ParamValue::Float(settings.hold_ms)),
        (Gate::RANGE, ParamValue::Float(settings.range_db)),
        (Gate::RATIO, ParamValue::Float(settings.ratio)),
        (Gate::KNEE, ParamValue::Float(settings.knee_db)),
        (Gate::DUCK, ParamValue::Bool(settings.duck)),
    ]
    .into_iter()
    .chain(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Gate),
            parameter.get(&settings.sidechain).param_value(),
        )
    }))
    .collect()
}

fn expander_values(settings: &ExpanderSettings) -> Vec<(ParameterId, ParamValue)> {
    use moiren_engine::processor::Expander;
    [
        (
            Expander::THRESHOLD,
            ParamValue::Float(settings.threshold_db),
        ),
        (Expander::ATTACK, ParamValue::Float(settings.attack_ms)),
        (Expander::RELEASE, ParamValue::Float(settings.release_ms)),
        (Expander::HOLD, ParamValue::Float(settings.hold_ms)),
        (Expander::RANGE, ParamValue::Float(settings.range_db)),
        (Expander::RATIO, ParamValue::Float(settings.ratio)),
        (Expander::KNEE, ParamValue::Float(settings.knee_db)),
    ]
    .into_iter()
    .chain(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Expander),
            parameter.get(&settings.sidechain).param_value(),
        )
    }))
    .collect()
}

fn ducker_values(settings: &DuckerSettings) -> Vec<(ParameterId, ParamValue)> {
    use moiren_engine::processor::Ducker;
    [
        (Ducker::THRESHOLD, ParamValue::Float(settings.threshold_db)),
        (Ducker::DEPTH, ParamValue::Float(settings.depth_db)),
        (Ducker::ATTACK, ParamValue::Float(settings.attack_ms)),
        (Ducker::HOLD, ParamValue::Float(settings.hold_ms)),
        (Ducker::RELEASE, ParamValue::Float(settings.release_ms)),
        (
            Ducker::HYSTERESIS,
            ParamValue::Float(settings.hysteresis_db),
        ),
        (Ducker::BYPASS, ParamValue::Bool(settings.bypass)),
    ]
    .into_iter()
    .chain(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Ducker),
            parameter.get(&settings.sidechain).param_value(),
        )
    }))
    .collect()
}

/// The live initial values one Limiter node ships as `DesiredParameter`s,
/// the same pattern as [`gate_values`] against `DynamicsProcessor::Limiter`.
fn limiter_values(settings: &LimiterSettings) -> Vec<(ParameterId, ParamValue)> {
    use moiren_engine::processor::Limiter;
    [
        (Limiter::THRESHOLD, ParamValue::Float(settings.threshold_db)),
        (Limiter::RELEASE, ParamValue::Float(settings.release_ms)),
        (
            Limiter::INPUT_GAIN,
            ParamValue::Float(settings.input_gain_db),
        ),
    ]
    .into_iter()
    .chain(SidechainParameter::ALL.into_iter().map(|parameter| {
        (
            parameter.id(DynamicsProcessor::Limiter),
            parameter.get(&settings.sidechain).param_value(),
        )
    }))
    .collect()
}

impl GraphPreparation {
    /// Default-settings translation used only by the tests; production always
    /// carries the effective audio settings through
    /// [`Self::configured_engine_project`].
    #[cfg(test)]
    pub fn engine_project(
        &self,
        max_block_frames: usize,
    ) -> Result<moiren_engine::host::EngineProject, String> {
        self.configured_engine_project(
            max_block_frames,
            &crate::service::AudioSettings::default(),
            crate::service::AudioLatencyProfile::default(),
        )
        .map_err(|failure| failure.cause)
    }

    pub fn configured_engine_project(
        &self,
        max_block_frames: usize,
        settings: &crate::service::AudioSettings,
        profile: crate::service::AudioLatencyProfile,
    ) -> Result<moiren_engine::host::EngineProject, PreparationFailure> {
        self.configured_engine_project_with_faults(
            max_block_frames,
            settings,
            profile,
            &mut Vec::new(),
        )
    }

    pub(crate) fn configured_engine_project_with_faults(
        &self,
        max_block_frames: usize,
        settings: &crate::service::AudioSettings,
        profile: crate::service::AudioLatencyProfile,
        preparation_faults: &mut Vec<GraphFault>,
    ) -> Result<moiren_engine::host::EngineProject, PreparationFailure> {
        use moiren_engine::{
            boundary::ClockRole,
            host::{DesiredParameter, EngineProject, NodeConfig, ParameterTarget},
            node::{
                DeviceOptions, EndpointSelector, InputConfig, InputSource, OutputConfig,
                OutputTarget, UNBOUND_SOFTWARE_NAME,
            },
            processor::{Gain, Pan},
        };
        settings
            .validate()
            .map_err(|error| PreparationFailure::graph_wide(error.to_string()))?;
        let profile_buffer = profile
            .requested_buffer_frames()
            .map(|frames| frames as usize);
        self.validate_state()
            .map_err(PreparationFailure::graph_wide)?;
        let mut project = EngineProject {
            graph: self.graph.clone(),
            ..EngineProject::default()
        };
        project.processing.engine.processing_sr = f64::from(settings.processing.sample_rate);
        project.processing.engine.max_block_frames = max_block_frames;
        project.processing.control_horizon_frames = u64::from(settings.processing.sample_rate);
        project.strips.extend(self.mixer_configs());
        let master = clock_master(&self.graph, &self.nodes, &self.exports);
        let mut endpoints = std::collections::BTreeSet::new();
        let mut inputs = std::collections::BTreeSet::new();
        let mut asio_driver: Option<String> = None;
        let mut physical_backend = |id: &str, node| {
            let backend = crate::service::physical_device_backend(id);
            if let Some(driver) = id.strip_prefix("asio:") {
                let driver = driver
                    .strip_prefix('{')
                    .and_then(|id| id.strip_suffix('}'))
                    .unwrap_or(driver);
                if !asio_driver
                    .get_or_insert_with(|| driver.to_owned())
                    .eq_ignore_ascii_case(driver)
                {
                    return Err(PreparationFailure::at(
                        node,
                        "Only one ASIO driver can be used in a graph",
                    ));
                }
            }
            Ok(backend)
        };
        let pinned = |endpoint_id: &String| EndpointSelector::PinnedEndpoint {
            endpoint_id: endpoint_id.clone(),
            stable_id: None,
        };
        for node in self.graph.nodes() {
            let state = self
                .nodes
                .iter()
                .find(|s| s.id == node.id())
                .expect("validated node state");
            let config = match node.kind() {
                NodeKind::Source if self.bound_export(node.id()).is_some() => {
                    let export = self.bound_export(node.id()).expect("matched export");
                    NodeConfig::Input(InputConfig {
                        source: InputSource::VirtualPlayback {
                            endpoint_id: export.endpoint_id,
                        },
                        channels: export.channels,
                        device: DeviceOptions::default(),
                    })
                }
                NodeKind::Sink if self.bound_export(node.id()).is_some() => {
                    let export = self.bound_export(node.id()).expect("matched export");
                    NodeConfig::Output(OutputConfig {
                        target: OutputTarget::VirtualMicrophone {
                            endpoint_id: export.endpoint_id,
                        },
                        channels: export.channels,
                        device: DeviceOptions {
                            clock_role: if Some(node.id()) == master {
                                ClockRole::Master
                            } else {
                                ClockRole::Follower
                            },
                            ..DeviceOptions::default()
                        },
                    })
                }
                NodeKind::Source => {
                    let mut device = DeviceOptions::default();
                    let source = match state.source.as_ref() {
                        None => {
                            preparation_faults.push(GraphFault {
                                subject: GraphSubject::Node(node.id()),
                                cause: crate::service::fault_causes::SOURCE_UNBOUND.into(),
                                hint: Some(
                                    crate::service::fault_causes::edit_hint(
                                        EditFailureKind::SourceUnbound,
                                    )
                                    .into(),
                                ),
                            });
                            InputSource::Software {
                                name: UNBOUND_SOFTWARE_NAME.into(),
                            }
                        }
                        Some(InputSelection::Physical { endpoint_id }) => {
                            if !inputs.insert(endpoint_id) {
                                return Err(PreparationFailure::at_with_kind(
                                    node.id(),
                                    EditFailureKind::SharedDevice,
                                    "Multiple Source nodes are bound to the same physical device",
                                ));
                            }
                            device = settings.effective_input(endpoint_id).device_options(
                                physical_backend(endpoint_id, node.id())?,
                                settings.processing.sample_rate,
                                ClockRole::Follower,
                            );
                            if device.period_frames.is_none()
                                && let Some(frames) = profile_buffer
                            {
                                device.period_frames = Some(frames);
                            }
                            InputSource::Physical(pinned(endpoint_id))
                        }
                        Some(InputSelection::Tone { frequency_hz }) => InputSource::Software {
                            name: format!("moiren:tone:{frequency_hz}"),
                        },
                    };
                    NodeConfig::Input(InputConfig {
                        source,
                        channels: node.channels(),
                        device,
                    })
                }
                NodeKind::Sink => {
                    let (target, device) = match state.output_endpoint_id.as_ref() {
                        None => {
                            preparation_faults.push(GraphFault {
                                subject: GraphSubject::Node(node.id()),
                                cause: crate::service::fault_causes::SINK_UNBOUND.into(),
                                hint: Some(
                                    crate::service::fault_causes::edit_hint(
                                        EditFailureKind::SinkUnbound,
                                    )
                                    .into(),
                                ),
                            });
                            (
                                OutputTarget::Software {
                                    name: UNBOUND_SOFTWARE_NAME.into(),
                                },
                                DeviceOptions::default(),
                            )
                        }
                        Some(endpoint) => {
                            if !endpoints.insert(endpoint.clone()) {
                                return Err(PreparationFailure::at_with_kind(
                                    node.id(),
                                    EditFailureKind::SharedDevice,
                                    "Multiple Sink nodes are bound to the same device",
                                ));
                            }
                            let clock_role = if Some(node.id()) == master {
                                ClockRole::Master
                            } else {
                                ClockRole::Follower
                            };
                            let mut device = settings.effective_output(endpoint).device_options(
                                physical_backend(endpoint, node.id())?,
                                settings.processing.sample_rate,
                                clock_role,
                            );
                            if device.period_frames.is_none()
                                && let Some(frames) = profile_buffer
                            {
                                device.period_frames = Some(frames);
                            }
                            (OutputTarget::Physical(pinned(endpoint)), device)
                        }
                    };
                    NodeConfig::Output(OutputConfig {
                        target,
                        channels: node.channels(),
                        device,
                    })
                }
                NodeKind::Gain => NodeConfig::Gain { initial: 1.0 },
                NodeKind::Pan => NodeConfig::Pan { initial: 0.0 },
                // The playlist node carries no live parameters; the ring size
                // comes from the node's builtin settings like the recorder's.
                NodeKind::MediaPlaylist => state
                    .builtin
                    .node_config(node.kind())
                    .map_err(|error| PreparationFailure::at(node.id(), error))?
                    .ok_or_else(|| {
                        PreparationFailure::at(
                            node.id(),
                            format!("missing settings for {:?} node", node.kind()),
                        )
                    })?,
                // Dynamics values are live parameters
                // (design 27, S3b-2). Keep the prepared processors' static
                // shapes at their defaults so editing a dynamics field does
                // not force a topology rebuild; the real values ride the
                // `DesiredParameter` initial values below.
                NodeKind::Compressor => NodeConfig::Compressor(Default::default()),
                NodeKind::Gate => NodeConfig::Gate(GateSettings::default()),
                NodeKind::Expander => NodeConfig::Expander(ExpanderSettings::default()),
                NodeKind::Ducker => NodeConfig::Ducker(DuckerSettings::default()),
                NodeKind::Limiter => NodeConfig::Limiter(LimiterSettings::default()),
                NodeKind::Eq
                | NodeKind::Delay
                | NodeKind::ChannelMapper
                | NodeKind::Recorder
                | NodeKind::Meter
                | NodeKind::SpectrumAnalyzer => state
                    .builtin
                    .node_config(node.kind())
                    .map_err(|error| PreparationFailure::at(node.id(), error))?
                    .ok_or_else(|| {
                        PreparationFailure::at(
                            node.id(),
                            format!("missing settings for {:?} node", node.kind()),
                        )
                    })?,
                NodeKind::Bus => NodeConfig::Bus,
                NodeKind::ChannelSplitter => NodeConfig::ChannelSplitter,
                NodeKind::Plugin => match plugin_entry(&self.plugins, state, node) {
                    Ok((assignment, entry)) => {
                        NodeConfig::Plugin(moiren_engine::processor::PluginSettings {
                            descriptor: entry.descriptor.clone(),
                            parameters: entry.parameters.clone(),
                            preset: assignment.preset.as_deref().map(std::sync::Arc::from),
                            preset_program: assignment.preset_program,
                            state_revision: self
                                .plugin_revisions
                                .get(&node.id())
                                .copied()
                                .unwrap_or(0),
                        })
                    }
                    Err(cause) => {
                        preparation_faults.push(GraphFault {
                            subject: GraphSubject::Node(node.id()),
                            cause: cause.into(),
                            hint: None,
                        });
                        NodeConfig::SilentPlugin
                    }
                },
            };
            project.nodes.insert(node.id(), config);
            let values = match node.kind() {
                NodeKind::Gain => vec![(Gain::LEVEL, ParamValue::Float(state.gain))],
                NodeKind::Pan => vec![
                    (Pan::POSITION, ParamValue::Float(state.pan)),
                    (Pan::MONO, ParamValue::Bool(state.mono)),
                    (Pan::SWAP, ParamValue::Bool(state.swap)),
                ],
                NodeKind::Compressor => CompressorParameter::ALL
                    .into_iter()
                    .map(|parameter| parameter.desired(state.compressor))
                    .chain(SidechainParameter::ALL.into_iter().map(|parameter| {
                        (
                            parameter.id(DynamicsProcessor::Compressor),
                            parameter.get(&state.compressor.sidechain).param_value(),
                        )
                    }))
                    .collect(),
                NodeKind::Gate => {
                    let resolved = state.builtin.resolved(node.kind());
                    let settings = resolved.gate().ok_or_else(|| {
                        PreparationFailure::at(node.id(), "missing settings for Gate node")
                    })?;
                    gate_values(settings)
                }
                NodeKind::Expander => {
                    let resolved = state.builtin.resolved(node.kind());
                    let settings = resolved.expander().ok_or_else(|| {
                        PreparationFailure::at(node.id(), "missing settings for Expander node")
                    })?;
                    expander_values(settings)
                }
                NodeKind::Ducker => {
                    let resolved = state.builtin.resolved(node.kind());
                    let settings = resolved.ducker().ok_or_else(|| {
                        PreparationFailure::at(node.id(), "missing settings for Ducker node")
                    })?;
                    ducker_values(settings)
                }
                NodeKind::Limiter => {
                    let resolved = state.builtin.resolved(node.kind());
                    let settings = resolved.limiter().ok_or_else(|| {
                        PreparationFailure::at(node.id(), "missing settings for Limiter node")
                    })?;
                    limiter_values(settings)
                }
                _ => Vec::new(),
            };
            project
                .parameters
                .extend(
                    values
                        .into_iter()
                        .map(|(parameter, value)| DesiredParameter {
                            target: ParameterTarget::Node {
                                node: node.id(),
                                parameter,
                            },
                            value,
                        }),
                );
        }
        project
            .validate()
            .map_err(|e| PreparationFailure::graph_wide(e.to_string()))?;
        Ok(project)
    }
    /// The primary Source/Sink nodes when present. An output-free or
    /// input-free graph is a valid project: absence is information, not an
    /// error, so callers decide what a missing side means for them.
    pub fn primary_io_nodes(&self) -> Result<(Option<NodeId>, Option<NodeId>), String> {
        self.validate_state()?;
        let source = primary_node_of(&self.graph, NodeKind::Source).map(|n| n.id());
        let sink = primary_node_of(&self.graph, NodeKind::Sink).map(|n| n.id());
        Ok((source, sink))
    }
    pub(super) fn validate_state(&self) -> Result<(), String> {
        self.graph.validate().map_err(|e| e.to_string())?;
        validate_exports(&self.exports, &self.graph)?;
        if self.graph.nodes().len() > 4096 || self.nodes.len() != self.graph.nodes().len() {
            return Err(
                "Node state count does not match the graph, or the graph exceeds 4096 nodes".into(),
            );
        }
        for node in self.graph.nodes() {
            if self
                .nodes
                .iter()
                .filter(|state| state.id == node.id())
                .count()
                != 1
            {
                return Err("Project node states do not match the topology identity".into());
            }
            let state = self
                .nodes
                .iter()
                .find(|state| state.id == node.id())
                .expect("unique state");
            validate_node_state(
                state,
                node.kind(),
                node.inputs().first().map_or(0, |port| port.channels()),
                node.channels(),
            )?;
        }
        Ok(())
    }
    fn bound_export(&self, node: NodeId) -> Option<&ExportIntent> {
        self.exports
            .iter()
            .find(|export| export.binding == Some(node))
    }
    pub fn gain_pan_nodes(&self) -> Option<(NodeId, NodeId)> {
        gain_pan_nodes(&self.graph)
    }
}

pub(super) fn gain_pan_nodes(graph: &moiren_core::graph::LogicalGraph) -> Option<(NodeId, NodeId)> {
    Some((
        primary_node_of(graph, NodeKind::Gain)?.id(),
        primary_node_of(graph, NodeKind::Pan)?.id(),
    ))
}

pub(in crate::service) fn plugin_entry<'a>(
    library: &'a PluginLibrary,
    state: &'a GraphNodeState,
    node: &moiren_core::graph::Node,
) -> Result<(&'a PluginAssignment, &'a crate::service::PluginEntry), &'static str> {
    use crate::service::{PluginAvailability, fault_causes::*};

    let assignment = state.plugin.as_ref().ok_or(PLUGIN_UNASSIGNED)?;
    let entry = match library.resolve_assignment(&assignment.id) {
        PluginAvailability::Available(entry) => entry,
        PluginAvailability::Unknown => return Err(PLUGIN_UNKNOWN),
        PluginAvailability::OutOfScope => return Err(PLUGIN_OUT_OF_SCOPE),
        PluginAvailability::Missing => return Err(PLUGIN_MISSING),
        PluginAvailability::Quarantined(_) => return Err(PLUGIN_QUARANTINED),
        PluginAvailability::Unsupported(_) => return Err(PLUGIN_UNSUPPORTED),
        PluginAvailability::ProbeFailed(_) => return Err(PLUGIN_PROBE_FAILED),
    };
    let width = entry
        .descriptor
        .effect_bus_width()
        .map_err(|_| PLUGIN_UNSUPPORTED)?;
    if width.get() as usize != node.channels() {
        return Err(PLUGIN_CHANNELS);
    }
    // The node must not carry more sidechain inputs than the resolved
    // descriptor declares: the surplus ports would have no bus to feed and
    // the engine would reject the whole plan. Fewer is fine — the plugin's
    // extra sidechains only appear on the node after a rebind — and a
    // different nominal width is fine, because a sidechain port accepts any
    // nonzero upstream width.
    let sidechains = node
        .inputs()
        .iter()
        .filter(|port| port.kind() == PortKind::Sidechain)
        .count();
    if sidechains > entry.descriptor.buses.aux_inputs.len() {
        return Err(PLUGIN_BUSES);
    }
    Ok((assignment, entry))
}
