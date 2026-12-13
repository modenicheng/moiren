use super::*;

/// After a state-mutating edit, re-run the single-source node domains on that
/// node. The caller discards `next` wholesale on failure, so no revert is
/// needed here.
fn validate_edited_node(next: &GraphSnapshot, node: NodeId) -> Result<(), String> {
    let topology = next.graph.get_node(node).map_err(|e| e.to_string())?;
    let state = next
        .nodes
        .iter()
        .find(|entry| entry.id == node)
        .ok_or("The node does not exist")?;
    validate_node_state(
        state,
        topology.kind(),
        topology.inputs().first().map_or(0, |port| port.channels()),
        topology.channels(),
    )
}

fn add_bus_input(graph: &mut LogicalGraph, bus: NodeId) -> Result<PortId, String> {
    let node = graph.get_node(bus).map_err(|e| e.to_string())?;
    if node.kind() != NodeKind::Bus {
        return Err(moiren_core::graph::GraphError::FixedPortLayout.to_string());
    }
    graph
        .add_input_port(bus, node.channels())
        .map_err(|e| e.to_string())
}

fn release_bus_input(graph: &mut LogicalGraph, node: NodeId, port: PortId) -> Result<(), String> {
    if graph
        .get_node(node)
        .is_ok_and(|node| node.kind() == NodeKind::Bus)
    {
        graph
            .remove_input_port(node, port)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn reconnect(graph: &mut LogicalGraph, edge: EdgeId, destination: PortId) -> Result<(), String> {
    let moved = graph.get_edge(edge).map_err(|e| e.to_string())?;
    if moved.dst_port() == destination {
        return Ok(());
    }
    let (source, old_node, old_port, params) = (
        moved.src_port(),
        moved.dst(),
        moved.dst_port(),
        *moved.params(),
    );
    if let Some(displaced) = graph
        .edges()
        .iter()
        .find(|e| e.dst_port() == destination)
        .map(|e| e.id())
    {
        // The destination keeps its identity. Only the input we leave may go away.
        graph.disconnect(displaced).map_err(|e| e.to_string())?;
    }
    graph.disconnect(edge).map_err(|e| e.to_string())?;
    release_bus_input(graph, old_node, old_port)?;
    graph
        .connect(source, destination, params)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Port sync for edits that record a plugin assignment (design 27
/// §4.5.2) — binding a plugin onto a node, or creating a node from the
/// library with one already assigned. The resolved descriptor owns the
/// port facts, so the node's port set aligns to the descriptor's bus
/// layout inside the same edit. The main width stays whatever the node
/// carries after the caller's adaptation — a width that still differs
/// from the descriptor faults at preparation exactly as before this sync
/// existed. Sidechain nominals come from the descriptor's `aux_inputs`
/// in declaration order, and surviving ports keep their [`PortId`], so
/// existing sidechain wires persist across rebinds. Ports the new layout
/// drops would strand their wires, so those edges are disconnected first
/// within the same edit: undo restores them together with the old
/// assignment. A plugin the library cannot resolve has no port facts to
/// sync against — the assignment stays as recorded and the existing
/// `PLUGIN_*` preparation faults present the problem.
fn sync_plugin_ports_to_descriptor(
    next: &mut GraphSnapshot,
    node: NodeId,
    library: &PluginLibrary,
    assignment: &PluginAssignment,
) -> Result<(), String> {
    let Some(entry) = library.get(&assignment.id) else {
        return Ok(());
    };
    let nominals: Vec<usize> = entry
        .descriptor
        .buses
        .aux_inputs
        .iter()
        .map(|bus| bus.channels as usize)
        .collect();
    let main_channels = next
        .graph
        .get_node(node)
        .map_err(|e| e.to_string())?
        .channels();
    // Wires landing on ports the new layout removes would strand the whole
    // sync; drop exactly those edges first. Everything landing on a
    // surviving port — main or sidechain, whatever its width — stays.
    let doomed: Vec<PortId> = next
        .graph
        .get_node(node)
        .map_err(|e| e.to_string())?
        .inputs()
        .iter()
        .enumerate()
        .skip(nominals.len() + 1)
        .map(|(_, port)| port.id())
        .collect();
    for edge in next
        .graph
        .edges()
        .iter()
        .filter(|edge| doomed.contains(&edge.dst_port()))
        .map(|edge| edge.id())
        .collect::<Vec<_>>()
    {
        next.graph.disconnect(edge).map_err(|e| e.to_string())?;
    }
    next.graph
        .sync_plugin_ports(node, main_channels, &nominals)
        .map_err(|e| e.to_string())
}

pub(super) fn edit_candidate(
    next: &mut GraphSnapshot,
    edit: GraphEdit,
    library: &PluginLibrary,
) -> Result<(), String> {
    match edit {
        GraphEdit::SetExports(exports) => {
            validate_exports(&exports, &next.graph)?;
            next.exports = exports;
        }
        GraphEdit::CreateVirtualPlayback {
            endpoint_id,
            node,
            name,
        } => {
            let channels = next
                .graph
                .get_node(node)
                .map_err(|e| e.to_string())?
                .channels();
            next.exports.push(ExportIntent {
                endpoint_id,
                direction: super::super::ExportDirection::Playback,
                name,
                channels,
                enabled: true,
                binding: None,
            });
            validate_exports(&next.exports, &next.graph)?;
            edit_candidate(
                next,
                GraphEdit::BindExport {
                    endpoint_id,
                    node: Some(node),
                },
                library,
            )?;
        }
        GraphEdit::SetBuiltin { node, state } => {
            let (kind, input_channels, output_channels) = {
                let topology = next
                    .graph
                    .get_node(node)
                    .map_err(|error| error.to_string())?;
                (
                    topology.kind(),
                    topology.inputs().first().map_or(0, |port| port.channels()),
                    topology.channels(),
                )
            };
            state.validate(kind, input_channels, output_channels)?;
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .builtin = state.resolved(kind);
        }
        GraphEdit::EditEqBand { node, edit } => {
            use super::EqBandEdit::*;
            let settings = eq_settings_mut(next, node)?;
            match edit {
                Add(band) => settings.bands.push(band),
                Remove(id) => {
                    let index = settings
                        .bands
                        .iter()
                        .position(|band| band.id == id)
                        .ok_or("The EQ band does not exist")?;
                    settings.bands.remove(index);
                }
                SetShape(id, shape) => eq_band_mut(settings, id)?.shape = shape,
                SetSlope(id, slope) => eq_band_mut(settings, id)?.slope = slope,
                Toggle(id) => {
                    let band = eq_band_mut(settings, id)?;
                    band.enabled = !band.enabled;
                }
            }
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetEqPoint {
            node,
            band,
            frequency_hz,
            gain_db,
        } => {
            let band = eq_band_mut(eq_settings_mut(next, node)?, band)?;
            band.frequency_hz = frequency_hz;
            if let Some(gain_db) = gain_db {
                band.gain_db = gain_db;
            }
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetBuiltinParameter {
            node,
            parameter,
            value,
        } => {
            use BuiltinParameter::*;
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            match (&mut entry.builtin, parameter) {
                (BuiltinState::Delay(settings), DelayTime) => settings.delay_ms = value,
                (BuiltinState::Delay(settings), DelayMix) => settings.mix = value,
                (BuiltinState::Eq(settings), EqFrequency(band)) => {
                    eq_band_mut(settings, band)?.frequency_hz = value
                }
                (BuiltinState::Eq(settings), EqGain(band)) => {
                    eq_band_mut(settings, band)?.gain_db = value
                }
                (BuiltinState::Ducker(settings), DuckerThreshold) => settings.threshold_db = value,
                (BuiltinState::Ducker(settings), DuckerDepth) => settings.depth_db = value,
                (BuiltinState::Ducker(settings), DuckerAttack) => settings.attack_ms = value,
                (BuiltinState::Ducker(settings), DuckerHold) => settings.hold_ms = value,
                (BuiltinState::Ducker(settings), DuckerRelease) => settings.release_ms = value,
                (BuiltinState::Ducker(settings), DuckerHysteresis) => {
                    settings.hysteresis_db = value
                }
                (BuiltinState::Expander(settings), ExpanderThreshold) => {
                    settings.threshold_db = value
                }
                (BuiltinState::Expander(settings), ExpanderAttack) => settings.attack_ms = value,
                (BuiltinState::Expander(settings), ExpanderRelease) => settings.release_ms = value,
                (BuiltinState::Expander(settings), ExpanderHold) => settings.hold_ms = value,
                (BuiltinState::Expander(settings), ExpanderRange) => settings.range_db = value,
                (BuiltinState::Expander(settings), ExpanderRatio) => settings.ratio = value,
                (BuiltinState::Expander(settings), ExpanderKnee) => settings.knee_db = value,
                (BuiltinState::Gate(settings), GateThreshold) => settings.threshold_db = value,
                (BuiltinState::Limiter(settings), LimiterThreshold) => {
                    settings.threshold_db = value
                }
                (BuiltinState::Delay(settings), DelayFeedback) => settings.feedback = value,
                (BuiltinState::Eq(settings), EqQ(band)) => eq_band_mut(settings, band)?.q = value,
                (BuiltinState::Gate(settings), GateAttack) => settings.attack_ms = value,
                (BuiltinState::Gate(settings), GateRelease) => settings.release_ms = value,
                (BuiltinState::Gate(settings), GateHold) => settings.hold_ms = value,
                (BuiltinState::Gate(settings), GateRange) => settings.range_db = value,
                (BuiltinState::Gate(settings), GateRatio) => settings.ratio = value,
                (BuiltinState::Gate(settings), GateKnee) => settings.knee_db = value,
                (BuiltinState::Limiter(settings), LimiterRelease) => settings.release_ms = value,
                (BuiltinState::Limiter(settings), LimiterInputGain) => {
                    settings.input_gain_db = value
                }
                _ => return Err("Parameter does not belong to this processor".into()),
            }
            validate_edited_node(next, node)?;
        }
        GraphEdit::ToggleChannelRoute {
            node,
            output,
            input,
        } => {
            use moiren_engine::processor::ChannelMapperSettings;
            let topology = next
                .graph
                .get_node(node)
                .map_err(|error| error.to_string())?;
            let inputs = topology.inputs().first().map_or(0, |port| port.channels());
            let outputs = topology.channels();
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            let Some(settings) = entry.builtin.channel_mapper() else {
                return Err("Channel routes only apply to a Channel Mapper node".into());
            };
            if input >= inputs || output >= outputs {
                return Err("Channel route is outside the node layout".into());
            }
            let mut matrix = channel_weights(settings, inputs, outputs);
            let weight = &mut matrix[output][input];
            *weight = if *weight == 0. { 1. } else { 0. };
            entry.builtin = BuiltinState::ChannelMapper(ChannelMapperSettings {
                mapping: Vec::new(),
                matrix,
            });
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetStripGain { node, gain } => {
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .mixer
                .gain = gain;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetCompressor {
            node,
            parameter,
            value,
        } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Compressor
            {
                return Err("Compressor parameters only apply to Compressor nodes".into());
            }
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .compressor
                .set(parameter, value);
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetSidechainParameter {
            node,
            processor,
            parameter,
            value,
        } => {
            // The edit names the owner processor, and the node kind has to
            // agree with it (R-ar); `of_kind` is `None` on every other kind.
            if DynamicsProcessor::of_kind(
                next.graph.get_node(node).map_err(|e| e.to_string())?.kind(),
            ) != Some(processor)
            {
                return Err("Sidechain parameters require a matching dynamics processor".into());
            }
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            let settings = match processor {
                // Compressor keeps its sidechain state on the dedicated
                // CompressorState; the others live in BuiltinState.
                DynamicsProcessor::Compressor => &mut entry.compressor.sidechain,
                DynamicsProcessor::Ducker => match &mut entry.builtin {
                    BuiltinState::Ducker(settings) => &mut settings.sidechain,
                    _ => return Err("Parameter does not belong to this processor".into()),
                },
                DynamicsProcessor::Gate => match &mut entry.builtin {
                    BuiltinState::Gate(settings) => &mut settings.sidechain,
                    _ => return Err("Parameter does not belong to this processor".into()),
                },
                DynamicsProcessor::Expander => match &mut entry.builtin {
                    BuiltinState::Expander(settings) => &mut settings.sidechain,
                    _ => return Err("Parameter does not belong to this processor".into()),
                },
                DynamicsProcessor::Limiter => match &mut entry.builtin {
                    BuiltinState::Limiter(settings) => &mut settings.sidechain,
                    _ => return Err("Parameter does not belong to this processor".into()),
                },
            };
            parameter
                .set(settings, value)
                .map_err(|error| match error {
                    SidechainValueError::KindMismatch => {
                        "The value kind does not match the sidechain parameter"
                    }
                    SidechainValueError::SourceOutOfRange => {
                        "The detector source must be Auto, Internal or External"
                    }
                })?;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetDuckerBypass { node, enabled } => {
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            let BuiltinState::Ducker(settings) = &mut entry.builtin else {
                return Err("Parameter does not belong to this processor".into());
            };
            settings.bypass = enabled;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetGateDuck { node, enabled } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Gate {
                return Err("Duck only applies to Gate nodes".into());
            }
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            match &mut entry.builtin {
                BuiltinState::Gate(settings) => settings.duck = enabled,
                _ => return Err("Parameter does not belong to this processor".into()),
            }
            validate_edited_node(next, node)?;
        }
        GraphEdit::AddNode { kind, channels } => {
            if next.graph.nodes().len() >= 4096 || channels > 256 {
                return Err(
                    "The graph is limited to 4096 nodes with at most 256 channels each".into(),
                );
            }
            let id = next
                .graph
                .create_node(kind, channels)
                .map_err(|e| e.to_string())?;
            next.nodes.push(GraphNodeState {
                id,
                label: default_label(kind).into(),
                gain: 1.0,
                pan: 0.0,
                mono: false,
                swap: false,
                mixer: super::MixerState::default(),
                compressor: super::CompressorState::default(),
                builtin: super::BuiltinState::for_kind(kind),
                source: None,
                output_endpoint_id: None,
                plugin: None,
                tint: None,
                media: (kind == NodeKind::MediaPlaylist).then_some(MediaState::empty()),
            });
        }
        GraphEdit::AddPluginNode {
            label,
            channels,
            assignment,
        } => {
            if next.graph.nodes().len() >= 4096 || channels > 256 {
                return Err(
                    "The graph is limited to 4096 nodes with at most 256 channels each".into(),
                );
            }
            let id = next
                .graph
                .create_node(NodeKind::Plugin, channels)
                .map_err(|e| e.to_string())?;
            next.nodes.push(GraphNodeState {
                id,
                label: sanitize_plugin_node_label(&label),
                gain: 1.0,
                pan: 0.0,
                mono: false,
                swap: false,
                mixer: super::MixerState::default(),
                compressor: super::CompressorState::default(),
                builtin: super::BuiltinState::for_kind(NodeKind::Plugin),
                source: None,
                output_endpoint_id: None,
                plugin: Some(assignment.clone()),
                tint: None,
                media: None,
            });
            next.plugin_revisions.insert(id, 1);
            // A node born with an assignment takes its port facts from the
            // same descriptor in the same edit; a fresh node carries no
            // wires, so the sync never has dangling edges to drop here.
            sync_plugin_ports_to_descriptor(next, id, library, &assignment)?;
            validate_edited_node(next, id)?;
        }
        GraphEdit::SetMixer { node, state } => {
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .mixer = state;
            validate_edited_node(next, node)?;
        }
        GraphEdit::ClearBinding(node) => {
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            entry.source = None;
            entry.output_endpoint_id = None;
            entry.plugin = None;
            next.plugin_revisions.remove(&node);
            for export in &mut next.exports {
                if export.binding == Some(node) {
                    export.binding = None;
                }
            }
        }
        GraphEdit::RemoveNode(node) => {
            next.plugin_revisions.remove(&node);
            let released: Vec<_> = next
                .graph
                .edges()
                .iter()
                .filter(|edge| edge.src() == node)
                .map(|edge| (edge.dst(), edge.dst_port()))
                .collect();
            next.graph.remove_node(node).map_err(|e| e.to_string())?;
            for (destination, port) in released {
                release_bus_input(&mut next.graph, destination, port)?;
            }
            next.nodes.retain(|s| s.id != node);
            for export in &mut next.exports {
                if export.binding == Some(node) {
                    export.binding = None;
                }
            }
        }
        GraphEdit::Connect {
            source,
            destination,
        } => {
            next.graph
                .connect(source, destination, SendParams::default())
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::ConnectReplacing {
            source,
            destination,
        } => {
            // The candidate only swaps in on full success, so a failed
            // connect half leaves the displaced edge exactly where it was.
            if let Some(edge) = next
                .graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == destination)
                .map(|edge| edge.id())
            {
                next.graph.disconnect(edge).map_err(|e| e.to_string())?;
            }
            next.graph
                .connect(source, destination, SendParams::default())
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::ConnectBusInput { source, bus } => {
            let destination = add_bus_input(&mut next.graph, bus)?;
            next.graph
                .connect(source, destination, SendParams::default())
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::Disconnect(edge) => {
            let removed = next.graph.disconnect(edge).map_err(|e| e.to_string())?;
            release_bus_input(&mut next.graph, removed.dst(), removed.dst_port())?;
        }
        GraphEdit::Reconnect { edge, destination } => {
            reconnect(&mut next.graph, edge, destination)?;
        }
        GraphEdit::ReconnectBusInput { edge, bus } => {
            let destination = add_bus_input(&mut next.graph, bus)?;
            reconnect(&mut next.graph, edge, destination)?;
        }
        GraphEdit::SetSend { edge, params } => {
            next.graph
                .set_send_params(edge, params)
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::AddBusInput(node) => {
            let channels = next
                .graph
                .get_node(node)
                .map_err(|e| e.to_string())?
                .channels();
            next.graph
                .add_input_port(node, channels)
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::RemoveBusInput { node, port } => {
            next.graph
                .remove_input_port(node, port)
                .map_err(|e| e.to_string())?;
        }
        GraphEdit::SetLabel { node, label } => {
            next.nodes
                .iter_mut()
                .find(|s| s.id == node)
                .ok_or("The node does not exist")?
                .label = label;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetNodeTint { node, tint } => {
            if tint.is_some_and(|tint| tint >= super::NODE_TINT_COUNT) {
                return Err("Unknown tint".into());
            }
            next.nodes
                .iter_mut()
                .find(|s| s.id == node)
                .ok_or("The node does not exist")?
                .tint = tint;
            validate_edited_node(next, node)?;
        }
        GraphEdit::EditMedia { node, edit } => {
            let entry = next
                .nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?;
            // Only a Media Playlist node carries playlist state, so the
            // `None` case doubles as the kind check.
            let Some(media) = entry.media.as_mut() else {
                return Err("Only Media Playlist nodes carry a playlist".into());
            };
            // `apply` leaves the state untouched on failure; the caller
            // discards the whole candidate on any error anyway.
            media.apply(edit)?;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetGain { node, gain } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Gain {
                return Err("Only Gain nodes have an adjustable gain".into());
            }
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .gain = gain;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetPan { node, pan } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Pan {
                return Err("Only Balance nodes have an adjustable position".into());
            }
            next.nodes
                .iter_mut()
                .find(|entry| entry.id == node)
                .ok_or("The node does not exist")?
                .pan = pan;
            validate_edited_node(next, node)?;
        }
        GraphEdit::BindSource { node, source } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Source {
                return Err("Only Source nodes can bind an input source".into());
            }
            for export in &mut next.exports {
                if export.binding == Some(node) {
                    export.binding = None;
                }
            }
            next.nodes
                .iter_mut()
                .find(|s| s.id == node)
                .ok_or("The node does not exist")?
                .source = Some(source);
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetMono { node, mono } => {
            next.nodes
                .iter_mut()
                .find(|state| state.id == node)
                .ok_or("The node does not exist")?
                .mono = mono;
            validate_edited_node(next, node)?;
        }
        GraphEdit::SetSwap { node, swap } => {
            next.nodes
                .iter_mut()
                .find(|state| state.id == node)
                .ok_or("The node does not exist")?
                .swap = swap;
            validate_edited_node(next, node)?;
        }
        GraphEdit::BindOutput { node, endpoint_id } => {
            if next.graph.get_node(node).map_err(|e| e.to_string())?.kind() != NodeKind::Sink {
                return Err("Only Sink nodes can bind a valid output device".into());
            }
            for export in &mut next.exports {
                if export.binding == Some(node) {
                    export.binding = None;
                }
            }
            next.nodes
                .iter_mut()
                .find(|s| s.id == node)
                .ok_or("The node does not exist")?
                .output_endpoint_id = Some(endpoint_id);
            validate_edited_node(next, node)?;
        }
        GraphEdit::BindPlugin {
            node,
            assignment,
            adapt_channels,
        } => {
            let kind = next.graph.get_node(node).map_err(|e| e.to_string())?.kind();
            if kind != NodeKind::Plugin {
                return Err("Only Plugin nodes can carry a plugin assignment".into());
            }
            // The width adaptation is part of the same candidate edit (one
            // revision, one undo step with the bind). The core rejects any
            // resize that would strand a connected route, so a caller that
            // proposes adaptation for a wired-incompatible node fails the
            // whole edit instead of losing its wiring.
            if let Some(channels) = adapt_channels
                && channels
                    != next
                        .graph
                        .get_node(node)
                        .map_err(|e| e.to_string())?
                        .channels()
            {
                next.graph
                    .set_node_channels(node, channels)
                    .map_err(|e| e.to_string())?;
                // A strip channel mode picked for the old width may not
                // exist at the new one; Normal is valid at every width.
                let state = next
                    .nodes
                    .iter_mut()
                    .find(|s| s.id == node)
                    .ok_or("The node does not exist")?;
                if state.mixer.channel_mode > channels + 2 {
                    state.mixer.channel_mode = 0;
                }
            }
            let entry = next
                .nodes
                .iter_mut()
                .find(|s| s.id == node)
                .ok_or("The node does not exist")?;
            let changed = entry.plugin != assignment;
            entry.plugin = assignment.clone();
            if assignment.is_none() {
                next.plugin_revisions.remove(&node);
            } else if changed || !next.plugin_revisions.contains_key(&node) {
                let rev = next
                    .plugin_revisions
                    .get(&node)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(1)
                    .max(1);
                next.plugin_revisions.insert(node, rev);
            }
            // The resolved descriptor — not the caller — owns the node's
            // port facts: sync the port set in this same edit so width
            // adaptation, sidechain rewiring and the bind stay one revision
            // and one undo step.
            if let Some(assignment) = &assignment {
                sync_plugin_ports_to_descriptor(next, node, library, assignment)?;
            }
            validate_edited_node(next, node)?;
        }
        GraphEdit::BindExport { endpoint_id, node } => {
            let (direction, channels, binding) = next
                .exports
                .iter()
                .find(|export| export.endpoint_id == endpoint_id)
                .map(|export| (export.direction, export.channels, export.binding))
                .ok_or("The virtual export does not exist")?;
            if let Some(node) = node {
                if direction == super::super::ExportDirection::Playback
                    && binding.is_some_and(|bound| bound != node)
                {
                    return Err(
                        "This virtual playback device is already bound to another input".into(),
                    );
                }
                let topology = next.graph.get_node(node).map_err(|e| e.to_string())?;
                if topology.kind() != direction.node_kind() {
                    return Err(match direction {
                        super::super::ExportDirection::Playback => {
                            "A Playback export can only bind an input node".into()
                        }
                        super::super::ExportDirection::Microphone => {
                            "A Microphone export can only bind an output node".into()
                        }
                    });
                }
                if topology.channels() != channels {
                    return Err(
                        "The virtual export and graph node have different channel counts".into(),
                    );
                }
                for other in &mut next.exports {
                    if other.endpoint_id != endpoint_id && other.binding == Some(node) {
                        other.binding = None;
                    }
                }
                let state = next
                    .nodes
                    .iter_mut()
                    .find(|state| state.id == node)
                    .ok_or("The graph node does not exist")?;
                match direction {
                    super::super::ExportDirection::Playback => state.source = None,
                    super::super::ExportDirection::Microphone => state.output_endpoint_id = None,
                }
            }
            next.exports
                .iter_mut()
                .find(|export| export.endpoint_id == endpoint_id)
                .expect("export validated above")
                .binding = node;
        }
    }
    Ok(())
}

fn sanitize_plugin_node_label(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&ch| ch != '\0').collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return default_label(NodeKind::Plugin).into();
    }
    if trimmed.len() <= 256 {
        return trimmed.into();
    }
    let mut end = 256;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = trimmed[..end].trim_end();
    if truncated.is_empty() {
        default_label(NodeKind::Plugin).into()
    } else {
        truncated.into()
    }
}

fn eq_settings_mut(
    next: &mut super::GraphSnapshot,
    node: NodeId,
) -> Result<&mut moiren_engine::processor::EqSettings, String> {
    match next
        .nodes
        .iter_mut()
        .find(|entry| entry.id == node)
        .map(|entry| &mut entry.builtin)
    {
        Some(BuiltinState::Eq(settings)) => Ok(settings),
        _ => Err("The EQ node does not exist".into()),
    }
}

fn eq_band_mut(
    settings: &mut moiren_engine::processor::EqSettings,
    id: u8,
) -> Result<&mut moiren_engine::processor::EqBand, String> {
    settings
        .bands
        .iter_mut()
        .find(|band| band.id == id)
        .ok_or_else(|| "The EQ band does not exist".into())
}
