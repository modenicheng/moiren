//! The shared binding picker rows for source and sink nodes (issue
//! #119, design 21 §3.4). The canvas chip's dropdown (`binding_menu`) and
//! the node inspector's Source/Output sections render the same entries
//! from here, so the two surfaces can no longer drift apart in content or
//! order. Physical pickers list both WASAPI endpoints and ASIO drivers.
//!
//! A source's list is class-filtered (2026-11-13 OBS-style split): the
//! stored template class (or the binding for older nodes) picks one of
//! [`SourceClass`]. Sinks use one node template with distinct physical and
//! virtual resource groups.

use super::*;
use crate::service::{
    AppSnapshot, ExportDirection, ExportIntent, GraphEdit, GraphNodeState, InputSelection,
};
use moiren_core::graph::{NodeId, NodeKind};

use super::node_catalog::SourceClass;

/// A picker choice edits a binding or requests a plugin scan.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BindingAction {
    Edit(GraphEdit),
    CreateVirtualPlayback(NodeId),
    /// Kick a sandboxed plugin scan; the list re-renders from the replaced
    /// library when the scan lands. Unchanged roots are served from the
    /// on-disk scan cache unless `force` bypasses it.
    ScanPlugins {
        force: bool,
    },
}

pub(super) fn create_virtual_playback(snapshot: &AppSnapshot, node: NodeId) -> GraphEdit {
    let name = (1..)
        .map(|number| t!("Moiren Playback %{number}", number = number).into_owned())
        .find(|name| {
            !snapshot
                .graph
                .exports
                .iter()
                .any(|export| export.name == *name)
        })
        .expect("a finite number of devices is already named");
    GraphEdit::CreateVirtualPlayback {
        endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes(
            *gpui_kit::accesskit::Uuid::new_v4().as_bytes(),
        ),
        node,
        name,
    }
}

/// What one choice binds. Also the stable identity both surfaces derive
/// their element ids from (the menu prefixes its `chip-` namespace), so
/// the same choice is addressable under each surface's own ids.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BindingTarget {
    Clear,
    Tone { frequency_hz: f64 },
    Input { endpoint_id: String },
    PlaybackExport { endpoint_id: String },
    CreateVirtualPlayback,
    Output { endpoint_id: String },
    MicrophoneExport { endpoint_id: String },
    Plugin { id: String },
    ScanPlugins,
    ForceScanPlugins,
}

impl BindingTarget {
    /// The choice's stable key, unique within one node's list.
    pub(crate) fn key(&self) -> SharedString {
        match self {
            Self::Clear => "unbind".into(),
            Self::Tone { .. } => "bind-tone".into(),
            Self::Input { endpoint_id } => format!("bind-input-{endpoint_id}").into(),
            Self::PlaybackExport { endpoint_id } => {
                format!("bind-playback-export-{endpoint_id}").into()
            }
            Self::CreateVirtualPlayback => "create-virtual-playback".into(),
            Self::Output { endpoint_id } => format!("bind-output-{endpoint_id}").into(),
            Self::MicrophoneExport { endpoint_id } => {
                format!("bind-microphone-export-{endpoint_id}").into()
            }
            Self::Plugin { id } => format!("bind-plugin-{id}").into(),
            Self::ScanPlugins => "scan-plugins".into(),
            Self::ForceScanPlugins => "force-scan-plugins".into(),
        }
    }
}

/// One rebinding choice: what it binds, the user-visible label both
/// surfaces render for it, and whether it is the node's current binding.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BindingChoice {
    pub target: BindingTarget,
    pub label: String,
    pub current: bool,
    pub action: BindingAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SinkGroup {
    Physical,
    VirtualMicrophones,
}

pub(super) enum BindingRow {
    Choice(BindingChoice),
    SinkGroup { group: SinkGroup, empty: bool },
}

/// The chip menu's entries for a node: its kind's picker list, or `None`
/// for kinds that carry no endpoint binding (the menu never opens).
/// `stored` is the presentation-tier source class remembered for the node
/// (spawn template or restored project intent), when the shell has one.
pub(super) fn picker_rows(
    snapshot: &AppSnapshot,
    id: NodeId,
    stored: Option<SourceClass>,
) -> Option<Vec<BindingRow>> {
    let kind = snapshot.graph.graph.get_node(id).ok()?.kind();
    let entry = snapshot.graph.node(id)?;
    let choices = match kind {
        NodeKind::Source => {
            let class = effective_source_class(snapshot, entry, stored);
            source_choices(snapshot, entry, class)
        }
        NodeKind::Sink => return Some(sink_rows(snapshot, entry)),
        NodeKind::Plugin => plugin_choices(snapshot, entry),
        _ => return None,
    };
    Some(choices.into_iter().map(BindingRow::Choice).collect())
}

/// The class a source node currently presents. The stored class is the
/// single source of truth for what a source node *is*: once a node carries
/// one (spawned from a template, restored from a project, or materialized
/// by the render sync), the live binding can never re-class it — the
/// binding only names *where* the node is wired. The binding-derived
/// fallback below exists solely for nodes that predate the split (the
/// default rig, older projects) on the frames before the render sync
/// materializes their class, and it freezes the moment that happens.
pub(crate) fn effective_source_class(
    snapshot: &AppSnapshot,
    entry: &GraphNodeState,
    stored: Option<SourceClass>,
) -> SourceClass {
    if let Some(class) = stored {
        return class;
    }
    match entry.source.as_ref() {
        Some(InputSelection::Physical { endpoint_id }) => {
            if crate::ui::state::is_virtual_endpoint(&snapshot.catalog, endpoint_id) {
                SourceClass::Virtual
            } else {
                SourceClass::Physical
            }
        }
        Some(InputSelection::Tone { .. }) => SourceClass::Tone,
        None if bound_export(snapshot, entry.id)
            .is_some_and(|export| export.direction == ExportDirection::Playback) =>
        {
            SourceClass::Virtual
        }
        None => SourceClass::Physical,
    }
}

/// The source picker's ordered list for one class: clear (only when
/// something is bound), then the class's resource rows. The tone
/// generator is a class of its own, so it appears only on tone nodes.
pub(crate) fn source_choices(
    snapshot: &AppSnapshot,
    entry: &GraphNodeState,
    class: SourceClass,
) -> Vec<BindingChoice> {
    let id = entry.id;
    let mut choices = Vec::new();
    if entry.source.is_some() || bound_export(snapshot, id).is_some() {
        choices.push(BindingChoice {
            target: BindingTarget::Clear,
            label: t!("Clear binding").to_string(),
            current: false,
            action: BindingAction::Edit(GraphEdit::ClearBinding(id)),
        });
    }
    if class == SourceClass::Tone {
        choices.push(BindingChoice {
            target: BindingTarget::Tone { frequency_hz: 440. },
            label: t!("Tone generator · 440 Hz").to_string(),
            current: matches!(entry.source, Some(InputSelection::Tone { .. })),
            action: BindingAction::Edit(GraphEdit::BindSource {
                node: id,
                source: InputSelection::Tone { frequency_hz: 440. },
            }),
        });
    }
    if class == SourceClass::Physical {
        for row in crate::ui::state::input_rows(&snapshot.catalog) {
            choices.push(BindingChoice {
                target: BindingTarget::Input {
                    endpoint_id: row.endpoint_id.clone(),
                },
                label: physical_label(&row),
                current: matches!(
                    &entry.source,
                    Some(InputSelection::Physical { endpoint_id }) if *endpoint_id == row.endpoint_id
                ),
                action: BindingAction::Edit(GraphEdit::BindSource {
                    node: id,
                    source: InputSelection::Physical {
                        endpoint_id: row.endpoint_id,
                    },
                }),
            });
        }
    }
    if class == SourceClass::Virtual {
        let channels = node_channels(snapshot, id);
        for export in playback_exports(snapshot).filter(|export| {
            export.channels == channels && export.binding.is_none_or(|bound| bound == id)
        }) {
            choices.push(BindingChoice {
                target: BindingTarget::PlaybackExport {
                    endpoint_id: export.endpoint_id.to_string(),
                },
                label: export.name.clone(),
                current: export.binding == Some(id),
                action: BindingAction::Edit(GraphEdit::BindExport {
                    endpoint_id: export.endpoint_id,
                    node: Some(id),
                }),
            });
        }
        if (1..=2).contains(&channels) && snapshot.graph.exports.len() < crate::service::MAX_EXPORTS
        {
            choices.push(BindingChoice {
                target: BindingTarget::CreateVirtualPlayback,
                label: t!("Create virtual playback device").into_owned(),
                current: false,
                action: BindingAction::CreateVirtualPlayback(id),
            });
        }
    }
    choices
}

/// The plugin picker's ordered list: clear (only when something is
/// assigned), the library's plugins, the cache-aware refresh, and the
/// forced rescan that bypasses the cache.
pub(crate) fn plugin_choices(snapshot: &AppSnapshot, entry: &GraphNodeState) -> Vec<BindingChoice> {
    let id = entry.id;
    let mut choices = Vec::new();
    if entry.plugin.is_some() {
        choices.push(BindingChoice {
            target: BindingTarget::Clear,
            label: t!("Clear binding").to_string(),
            current: false,
            action: BindingAction::Edit(GraphEdit::ClearBinding(id)),
        });
    }
    for (plugin_id, label) in snapshot.plugins.picker_rows() {
        // Re-picking the plugin that is already assigned re-binds it without
        // disturbing its preset selection; a different plugin starts fresh.
        let assignment = match entry.plugin.as_ref() {
            Some(existing) if existing.id == plugin_id => existing.clone(),
            _ => crate::service::PluginAssignment {
                id: plugin_id.clone(),
                preset: None,
                preset_program: None,
            },
        };
        // Width adaptation rides the same bind when the plugin's bus width
        // differs from the node's — but only when the edit cannot strand a
        // connected route: the core rejects a resize whose far side keeps
        // the old width, so a wired-incompatible node binds in place and
        // keeps the preparation width fault as the presentation instead of
        // losing its wiring.
        let adapt_channels = plugin_width(snapshot, &plugin_id).and_then(|width| {
            (width != node_channels(snapshot, id))
                .then_some(width)
                .filter(|width| !edges_strand(snapshot, id, *width))
        });
        choices.push(BindingChoice {
            target: BindingTarget::Plugin {
                id: plugin_id.clone(),
            },
            label,
            current: entry
                .plugin
                .as_ref()
                .is_some_and(|assignment| assignment.id == plugin_id),
            action: BindingAction::Edit(GraphEdit::BindPlugin {
                node: id,
                assignment: Some(assignment),
                adapt_channels,
            }),
        });
    }
    choices.push(BindingChoice {
        target: BindingTarget::ScanPlugins,
        label: t!("Scan plugin folders").to_string(),
        current: false,
        action: BindingAction::ScanPlugins { force: false },
    });
    choices.push(BindingChoice {
        target: BindingTarget::ForceScanPlugins,
        label: t!("Force full rescan").to_string(),
        current: false,
        action: BindingAction::ScanPlugins { force: true },
    });
    choices
}

/// The plugin's bus width the node must carry, or `None` when the plugin is
/// missing from the library or reports zero (a descriptor the format cannot
/// answer without instantiation — never a safe width).
fn plugin_width(snapshot: &AppSnapshot, plugin_id: &str) -> Option<usize> {
    snapshot
        .plugins
        .get(plugin_id)
        .map(|plugin| plugin.descriptor.channels() as usize)
        .filter(|width| *width > 0)
}

fn node_channels(snapshot: &AppSnapshot, id: NodeId) -> usize {
    snapshot
        .graph
        .graph
        .get_node(id)
        .map(|node| node.channels())
        .unwrap_or_default()
}

/// Whether binding `width` on the node would strand an incident route: the
/// same equal-width rule the graph's connect contract enforces, evaluated
/// against each far endpoint port.
fn edges_strand(snapshot: &AppSnapshot, id: NodeId, width: usize) -> bool {
    snapshot.graph.graph.edges().iter().any(|edge| {
        let far_port = if edge.src() == id {
            edge.dst_port()
        } else if edge.dst() == id {
            edge.src_port()
        } else {
            return false;
        };
        snapshot
            .graph
            .graph
            .get_port(far_port)
            .is_ok_and(|far| far.channels() != width)
    })
}

fn physical_label(row: &crate::service::DeviceRow) -> String {
    let backend = crate::service::physical_device_backend(&row.endpoint_id);
    format!("{} · {}", row.name, t!(backend.title()))
}

/// Clear is available for any saved binding, even if its device is missing.
/// Both resource groups remain identifiable when their lists are empty.
pub(super) fn sink_rows(snapshot: &AppSnapshot, entry: &GraphNodeState) -> Vec<BindingRow> {
    let id = entry.id;
    let mut rows = Vec::new();
    if entry.output_endpoint_id.is_some() || bound_export(snapshot, id).is_some() {
        rows.push(BindingRow::Choice(BindingChoice {
            target: BindingTarget::Clear,
            label: t!("Clear binding").to_string(),
            current: false,
            action: BindingAction::Edit(GraphEdit::ClearBinding(id)),
        }));
    }
    let mut physical = crate::ui::state::output_rows(&snapshot.catalog)
        .into_iter()
        .peekable();
    rows.push(BindingRow::SinkGroup {
        group: SinkGroup::Physical,
        empty: physical.peek().is_none(),
    });
    for row in physical {
        rows.push(BindingRow::Choice(BindingChoice {
            target: BindingTarget::Output {
                endpoint_id: row.endpoint_id.clone(),
            },
            label: physical_label(&row),
            current: entry.output_endpoint_id.as_deref() == Some(row.endpoint_id.as_str()),
            action: BindingAction::Edit(GraphEdit::BindOutput {
                node: id,
                endpoint_id: row.endpoint_id,
            }),
        }));
    }
    let mut microphones = microphone_exports(snapshot).peekable();
    rows.push(BindingRow::SinkGroup {
        group: SinkGroup::VirtualMicrophones,
        empty: microphones.peek().is_none(),
    });
    for export in microphones {
        rows.push(BindingRow::Choice(BindingChoice {
            target: BindingTarget::MicrophoneExport {
                endpoint_id: export.endpoint_id.to_string(),
            },
            label: export.name.clone(),
            current: export.binding == Some(id),
            action: BindingAction::Edit(GraphEdit::BindExport {
                endpoint_id: export.endpoint_id,
                node: Some(id),
            }),
        }));
    }
    rows
}

/// The enabled export bound to the node, if any: an export claims a node's
/// binding away from the picker's own selections.
pub(super) fn bound_export(snapshot: &AppSnapshot, id: NodeId) -> Option<&ExportIntent> {
    snapshot
        .graph
        .exports
        .iter()
        .find(|export| export.enabled && export.binding == Some(id))
}

fn playback_exports(snapshot: &AppSnapshot) -> impl Iterator<Item = &ExportIntent> {
    snapshot
        .graph
        .exports
        .iter()
        .filter(|export| export.enabled && export.direction == ExportDirection::Playback)
}

fn microphone_exports(snapshot: &AppSnapshot) -> impl Iterator<Item = &ExportIntent> {
    snapshot
        .graph
        .exports
        .iter()
        .filter(|export| export.enabled && export.direction == ExportDirection::Microphone)
}

#[cfg(test)]
mod tests {
    // No `use super::*` here: the glob re-exports gpui_kit's `test`, which
    // shadows the std #[test] attribute (the PR #28 trap).
    use super::{
        BindingAction, BindingChoice, BindingRow, BindingTarget, SinkGroup, SourceClass,
        effective_source_class, picker_rows, plugin_choices, plugin_width, sink_rows,
        source_choices,
    };
    use crate::service::{
        AppSnapshot, DeviceRow, ExportDirection, ExportIntent, GraphEdit, InputSelection,
    };
    use moiren_core::graph::NodeKind;
    use moiren_engine::audio_config::AudioBackend;
    use moiren_engine::node::VirtualEndpointId;

    fn snapshot(backend: AudioBackend) -> crate::service::AppSnapshot {
        let mut context = crate::service::ServiceContext::default();
        context.audio_settings.backend = backend;
        let virtual_id = moiren_engine::node::VirtualEndpointId::from_bytes([0x42; 16]);
        context.catalog = std::sync::Arc::new(crate::service::DeviceCatalog {
            inputs: vec![
                crate::service::DeviceRow {
                    endpoint_id: "microphone".into(),
                    name: "Microphone".into(),
                },
                crate::service::DeviceRow {
                    endpoint_id: "vad-endpoint".into(),
                    name: "VAD device".into(),
                },
            ],
            outputs: vec![crate::service::DeviceRow {
                endpoint_id: "speakers".into(),
                name: "Speakers".into(),
            }],
            asio_drivers: vec![crate::service::DeviceRow {
                endpoint_id: "asio:{driver}".into(),
                name: "ASIO interface".into(),
            }],
            vad_endpoints: [(virtual_id, "vad-endpoint".into())].into_iter().collect(),
            ..Default::default()
        });
        let mut snapshot = crate::service::snapshot(&context);
        std::sync::Arc::make_mut(&mut snapshot.graph).exports =
            vec![crate::service::ExportIntent {
                endpoint_id: virtual_id,
                direction: crate::service::ExportDirection::Playback,
                name: "Game sink".into(),
                channels: 2,
                enabled: true,
                binding: None,
            }];
        snapshot
    }

    fn labels(choices: &[BindingChoice]) -> Vec<&str> {
        choices.iter().map(|choice| choice.label.as_str()).collect()
    }

    fn sink_entry(snapshot: &AppSnapshot) -> crate::service::GraphNodeState {
        let node = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap();
        snapshot.graph.node(node.id()).unwrap().clone()
    }

    #[test]
    fn sink_picker_offers_both_backends_and_enabled_microphone_exports() {
        for backend in [AudioBackend::Wasapi, AudioBackend::Asio] {
            let mut snapshot = snapshot(backend);
            let entry = sink_entry(&snapshot);
            let microphone = VirtualEndpointId::from_bytes([0x43; 16]);
            let catalog = std::sync::Arc::make_mut(&mut snapshot.catalog);
            let owned_row = DeviceRow {
                endpoint_id: "vad-endpoint".into(),
                name: "VAD device".into(),
            };
            catalog.outputs.push(owned_row.clone());
            catalog.asio_drivers.push(owned_row);
            let exports = &mut std::sync::Arc::make_mut(&mut snapshot.graph).exports;
            exports.push(ExportIntent {
                endpoint_id: microphone,
                direction: ExportDirection::Microphone,
                name: "Streaming microphone".into(),
                channels: 2,
                enabled: true,
                binding: Some(entry.id),
            });
            exports.push(ExportIntent {
                endpoint_id: VirtualEndpointId::from_bytes([0x44; 16]),
                direction: ExportDirection::Microphone,
                name: "Disabled microphone".into(),
                channels: 2,
                enabled: false,
                binding: None,
            });

            let rows = picker_rows(&snapshot, entry.id, None).unwrap();
            let [
                BindingRow::Choice(clear),
                BindingRow::SinkGroup {
                    group: SinkGroup::Physical,
                    empty: false,
                },
                BindingRow::Choice(wasapi),
                BindingRow::Choice(asio),
                BindingRow::SinkGroup {
                    group: SinkGroup::VirtualMicrophones,
                    empty: false,
                },
                BindingRow::Choice(virtual_mic),
            ] = rows.as_slice()
            else {
                panic!(
                    "expected Clear and both physical backends and one virtual choice for {backend:?}"
                );
            };
            assert_eq!(
                clear.action,
                BindingAction::Edit(GraphEdit::ClearBinding(entry.id))
            );
            for (choice, id, api) in [
                (wasapi, "speakers", "WASAPI"),
                (asio, "asio:{driver}", "ASIO"),
            ] {
                assert_eq!(
                    choice.action,
                    BindingAction::Edit(GraphEdit::BindOutput {
                        node: entry.id,
                        endpoint_id: id.into(),
                    })
                );
                assert!(choice.label.ends_with(api));
                assert!(!choice.current);
            }
            assert_eq!(
                virtual_mic.action,
                BindingAction::Edit(GraphEdit::BindExport {
                    endpoint_id: microphone,
                    node: Some(entry.id),
                })
            );
            assert!(virtual_mic.current);
        }
    }

    #[test]
    fn sink_picker_keeps_clear_for_legacy_and_missing_bindings() {
        let mut snapshot = snapshot(AudioBackend::Wasapi);
        let catalog = std::sync::Arc::make_mut(&mut snapshot.catalog);
        catalog.outputs.clear();
        catalog.asio_drivers.clear();
        let mut entry = sink_entry(&snapshot);
        for endpoint_id in ["vad-endpoint", "missing-output"] {
            entry.output_endpoint_id = Some(endpoint_id.into());
            let rows = sink_rows(&snapshot, &entry);
            let [BindingRow::Choice(clear), groups @ ..] = rows.as_slice() else {
                panic!("saved sink binding should offer Clear");
            };
            assert_eq!(clear.target, BindingTarget::Clear);
            assert!(matches!(
                groups,
                [
                    BindingRow::SinkGroup {
                        group: SinkGroup::Physical,
                        empty: true
                    },
                    BindingRow::SinkGroup {
                        group: SinkGroup::VirtualMicrophones,
                        empty: true
                    },
                ]
            ));
        }
    }

    fn source_entry(snapshot: &crate::service::AppSnapshot) -> &crate::service::GraphNodeState {
        let node = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap();
        snapshot
            .graph
            .nodes
            .iter()
            .find(|entry| entry.id == node.id())
            .unwrap()
    }

    fn unbound_entry(snapshot: &mut crate::service::AppSnapshot) -> crate::service::GraphNodeState {
        let entry = source_entry(snapshot).clone();
        let owned = std::sync::Arc::make_mut(&mut snapshot.graph);
        owned
            .nodes
            .iter_mut()
            .find(|state| state.id == entry.id)
            .unwrap()
            .source = None;
        source_entry(snapshot).clone()
    }

    #[test]
    fn physical_source_picker_offers_both_backends_independent_of_startup_preference() {
        for backend in [AudioBackend::Wasapi, AudioBackend::Asio] {
            let mut snapshot = snapshot(backend);
            let entry = unbound_entry(&mut snapshot);
            let choices = source_choices(&snapshot, &entry, SourceClass::Physical);
            assert_eq!(
                labels(&choices),
                ["Microphone · WASAPI", "ASIO interface · ASIO"]
            );
            assert_eq!(
                choices[1].action,
                BindingAction::Edit(GraphEdit::BindSource {
                    node: entry.id,
                    source: InputSelection::Physical {
                        endpoint_id: "asio:{driver}".into()
                    },
                })
            );
        }
    }

    #[test]
    fn virtual_choices_only_offer_managed_devices_and_creation() {
        let mut snapshot = snapshot(AudioBackend::Wasapi);
        let entry = unbound_entry(&mut snapshot);
        let choices = source_choices(&snapshot, &entry, SourceClass::Virtual);
        assert_eq!(
            labels(&choices),
            vec!["Game sink", "Create virtual playback device"]
        );
        std::sync::Arc::make_mut(&mut snapshot.graph)
            .exports
            .clear();
        let choices = source_choices(&snapshot, &entry, SourceClass::Virtual);
        assert_eq!(labels(&choices), vec!["Create virtual playback device"]);
    }

    /// The bound-to text resolves a VAD endpoint through the virtual rows,
    /// so a virtual-class source names its device instead of reading
    /// "Unavailable input".
    #[test]
    fn source_name_resolves_virtual_endpoints() {
        let snapshot = snapshot(AudioBackend::Wasapi);
        assert_eq!(
            crate::ui::presentation::source_name(
                &snapshot,
                &InputSelection::Physical {
                    endpoint_id: "vad-endpoint".into(),
                },
            ),
            "VAD device",
            "owned endpoints resolve through the virtual rows"
        );
        assert_eq!(
            crate::ui::presentation::source_name(
                &snapshot,
                &InputSelection::Physical {
                    endpoint_id: "vanished".into(),
                },
            ),
            "Unavailable input",
        );
    }

    /// The tone class keeps the generator picker; the physical class drops
    /// it — a tone node and a mic node no longer offer each other's
    /// resources (the OBS-style split).
    #[test]
    fn tone_class_keeps_the_generator_and_other_classes_drop_it() {
        let snapshot = snapshot(AudioBackend::Wasapi);
        let entry = source_entry(&snapshot);
        let tone = source_choices(&snapshot, entry, SourceClass::Tone);
        assert_eq!(
            labels(&tone),
            vec!["Clear binding", "Tone generator · 440 Hz"]
        );
        let physical = source_choices(&snapshot, entry, SourceClass::Physical);
        assert!(!labels(&physical).contains(&"Tone generator · 440 Hz"));
    }

    /// The stored class is the single source of truth for a source node's
    /// presentation identity: once present, no binding — not even one from
    /// another class, e.g. restored by undo or an older project — can
    /// re-class the node. The binding only infers the class for nodes that
    /// predate the split, until the render sync materializes it.
    #[test]
    fn effective_class_follows_the_stored_intent_before_the_binding() {
        let snapshot = snapshot(AudioBackend::Wasapi);
        let base = source_entry(&snapshot).clone();
        for (source, stored) in [
            (
                Some(InputSelection::Physical {
                    endpoint_id: "vad-endpoint".into(),
                }),
                SourceClass::Physical,
            ),
            (
                Some(InputSelection::Physical {
                    endpoint_id: "microphone".into(),
                }),
                SourceClass::Virtual,
            ),
        ] {
            let entry = crate::service::GraphNodeState {
                source: source.clone(),
                ..base.clone()
            };
            // A live binding never overrides the stored identity.
            assert_eq!(
                effective_source_class(&snapshot, &entry, Some(stored)),
                stored,
                "binding {source:?} must not re-class a {stored:?} node"
            );
        }
        // Absent classes infer once from the binding — the bootstrap for
        // the default rig and pre-split projects.
        for (source, expected) in [
            (
                Some(InputSelection::Physical {
                    endpoint_id: "vad-endpoint".into(),
                }),
                SourceClass::Virtual,
            ),
            (
                Some(InputSelection::Physical {
                    endpoint_id: "microphone".into(),
                }),
                SourceClass::Physical,
            ),
            (
                Some(InputSelection::Tone { frequency_hz: 440. }),
                SourceClass::Tone,
            ),
            (None, SourceClass::Physical),
        ] {
            let entry = crate::service::GraphNodeState {
                source: source.clone(),
                ..base.clone()
            };
            assert_eq!(
                effective_source_class(&snapshot, &entry, None),
                expected,
                "an absent class with binding {source:?} must bootstrap as {expected:?}"
            );
        }
    }

    /// The picker's width-adaptation preflight: an unwired node proposes the
    /// plugin's bus width, a wired node whose route cannot follow binds in
    /// place (the fault stays the presentation), and the preflight helpers
    /// answer a missing plugin with no width at all.
    #[test]
    fn plugin_picker_adapts_unwired_nodes_and_spares_wired_routes() {
        use crate::service::{GraphEdit, PluginLibrary, ServiceGraph};
        use moiren_plugins::spec::{PluginDescriptor, PluginFormat};

        let descriptor = |channels: u32| PluginDescriptor {
            format: PluginFormat::Clap,
            path: "/plugins/adapt.clap".into(),
            id: "org.moiren.adapt".into(),
            name: "Adapt Fixture".into(),
            vendor: "Moiren".into(),
            version: "1.0".into(),
            input_channels: channels,
            output_channels: channels,
            is_synth: false,
            has_editor: false,
        };
        let library = PluginLibrary::from_sandbox_report(moiren_plugins::sandbox::SandboxReport {
            descriptors: vec![moiren_plugins::sandbox::SandboxDescriptor {
                descriptor: descriptor(6),
                parameters: Vec::new(),
                latency_frames: 0,
                presets: Vec::new(),
            }],
            failures: Vec::new(),
        });

        let plugin_row_action = |graph: crate::service::GraphSnapshot, library: &PluginLibrary| {
            let mut snapshot = snapshot(AudioBackend::Wasapi);
            *std::sync::Arc::make_mut(&mut snapshot.graph) = graph;
            snapshot.plugins = std::sync::Arc::new(library.clone());
            let plugin = snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Plugin)
                .unwrap()
                .id();
            let entry = snapshot.graph.node(plugin).unwrap().clone();
            let action = plugin_choices(&snapshot, &entry)
                .into_iter()
                .find(|choice| matches!(choice.target, BindingTarget::Plugin { .. }))
                .expect("plugin row")
                .action;
            (action, plugin)
        };
        // An unwired stereo node: the picker proposes widening to the plugin.
        let mut unwired = ServiceGraph::default();
        unwired
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Plugin,
                channels: 2,
            })
            .unwrap();
        let (action, plugin) = plugin_row_action(unwired.snapshot(), &library);
        let BindingAction::Edit(GraphEdit::BindPlugin {
            node,
            adapt_channels,
            ..
        }) = &action
        else {
            panic!("expected an edit action, got {action:?}")
        };
        assert_eq!(*node, plugin);
        assert_eq!(*adapt_channels, Some(6));

        // The same node wired to its 2ch source: the route cannot follow,
        // so the row binds in place with no adaptation.
        let mut wired = ServiceGraph::default();
        wired
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Plugin,
                channels: 2,
            })
            .unwrap();
        let source = wired
            .snapshot()
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id();
        let source_out = wired.snapshot().graph.get_node(source).unwrap().outputs()[0].id();
        let plugin_in = wired
            .snapshot()
            .graph
            .get_node(
                wired
                    .snapshot()
                    .graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Plugin)
                    .unwrap()
                    .id(),
            )
            .unwrap()
            .inputs()[0]
            .id();
        wired
            .edit(GraphEdit::Connect {
                source: source_out,
                destination: plugin_in,
            })
            .unwrap();
        let (action, plugin) = plugin_row_action(wired.snapshot(), &library);
        let BindingAction::Edit(GraphEdit::BindPlugin {
            node,
            adapt_channels,
            ..
        }) = &action
        else {
            panic!("expected an edit action, got {action:?}")
        };
        assert_eq!(*node, plugin);
        assert_eq!(*adapt_channels, None);

        // The width helpers: a missing plugin has no width to adapt to.
        let mut snapshot = snapshot(AudioBackend::Wasapi);
        snapshot.plugins = std::sync::Arc::new(library);
        assert_eq!(plugin_width(&snapshot, "CLAP|missing|/gone.clap"), None);
    }
}
