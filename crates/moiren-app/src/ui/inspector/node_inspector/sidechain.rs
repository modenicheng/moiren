//! The dynamics processors' sidechain detector front end in the inspector
//! (design 27, S3c-3): the section Compressor, Gate, Expander and Limiter
//! mount, plus the switch and flag helpers their controls share with the
//! Ducker's. The section edits the *request* — source choice, audition,
//! filters and link, all over the shared realtime parameter channel — and
//! shows the engine's *observation* beside it: the effective source is read
//! from `EffectiveSources`, never derived from the candidate graph
//! (FRONTEND.md §3.3). The one thing the candidate graph does answer is
//! whether anything lands on the sidechain input, which only warns that an
//! `External` request has nothing to listen to.
use super::*;
use crate::service::{
    BuiltinValue, DynamicsProcessor, GraphEdit, GraphSnapshot, SidechainParameter,
};
use crate::ui::inspector::dials::{dial_bank, sidechain_dials, sidechain_key_prefix};
use moiren_core::graph::{Node, NodeId, PortKind};
use moiren_engine::processor::{EffectiveSource, SidechainSettings, SidechainSource};
use moiren_i18n::t;

/// A caption-led switch over one boolean graph edit, in the style of the
/// Ducker's bypass and audition rows.
pub(super) fn switch(
    key: impl Into<SharedString>,
    title: impl Into<SharedString>,
    checked: bool,
    request: impl Fn(bool) -> GraphEdit + 'static,
    cx: &Context<StudioShell>,
) -> Div {
    let this = cx.entity();
    let key: SharedString = key.into();
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(label(title))
        .child(
            component::switch::Switch::new(key)
                .checked(checked)
                .on_click(move |enabled, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::EditGraph(request(*enabled)))
                        });
                        cx.notify();
                    });
                }),
        )
}

/// The edit that flips one boolean sidechain parameter of `processor` on
/// `node`.
pub(super) fn set_flag(
    node: NodeId,
    processor: DynamicsProcessor,
    parameter: SidechainParameter,
) -> impl Fn(bool) -> GraphEdit {
    move |enabled| GraphEdit::SetSidechainParameter {
        node,
        processor,
        parameter,
        value: BuiltinValue::Bool(enabled),
    }
}

/// The source choice's documented encoding on the edit channel: 0 = Auto,
/// 1 = Internal, 2 = External (the same order `SidechainParameter::set`
/// decodes).
pub(super) fn source_index(source: SidechainSource) -> i64 {
    match source {
        SidechainSource::Auto => 0,
        SidechainSource::Internal => 1,
        SidechainSource::External => 2,
    }
}

pub(super) fn source_label(source: SidechainSource) -> SharedString {
    match source {
        SidechainSource::Auto => t!("Auto").into(),
        SidechainSource::Internal => t!("Internal").into(),
        SidechainSource::External => t!("External").into(),
    }
}

/// Whether an edge lands on one of `node`'s sidechain-kind inputs. A
/// candidate routing fact, not a detector reading: it only says a feed is
/// wired, never that the engine is listening to it.
pub(super) fn sidechain_wired(graph: &GraphSnapshot, node: &Node) -> bool {
    node.inputs()
        .iter()
        .filter(|port| port.kind() == PortKind::Sidechain)
        .any(|port| {
            graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.dst_port() == port.id())
        })
}

/// The effective source as the inspector spells it: Internal / External /
/// External (silent) from the engine, `—` without a recent publication.
pub(super) fn effective_source_text(source: Option<EffectiveSource>) -> String {
    match source {
        Some(EffectiveSource::Internal) => t!("Internal").into_owned(),
        Some(EffectiveSource::External) => t!("External").into_owned(),
        Some(EffectiveSource::ExternalSilent) => t!("External (silent)").into_owned(),
        None => "—".into(),
    }
}

/// One segment's press: the source choice over the shared channel. Pressing
/// the already-selected segment is not an edit.
fn select_source(
    cx: &Context<StudioShell>,
    node: NodeId,
    processor: DynamicsProcessor,
    source: SidechainSource,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let this = cx.entity();
    move |_, _, cx| {
        this.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            let selected = graph
                .kind_of(node)
                .and_then(|kind| processor.sidechain_on(kind, graph.node(node)?))
                .is_some_and(|settings| settings.source == source);
            if !selected {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::SetSidechainParameter {
                        node,
                        processor,
                        parameter: SidechainParameter::Source,
                        value: BuiltinValue::Int(source_index(source)),
                    }))
                });
            }
            cx.notify();
        });
    }
}

/// The sidechain section body for `processor` on `node`: the source choice,
/// the unwired-External warning, the observed effective source, audition,
/// the two filter switches and the three sidechain dials.
pub(super) fn section(
    shell: &StudioShell,
    node: &Node,
    settings: &SidechainSettings,
    processor: DynamicsProcessor,
    cx: &Context<StudioShell>,
) -> Div {
    let id = node.id();
    let prefix = sidechain_key_prefix(processor);
    let (effective, unwired) = {
        let state = shell.state.read(cx);
        (
            state.effective_sources.reading(id),
            settings.source == SidechainSource::External
                && !sidechain_wired(&state.snapshot.graph, node),
        )
    };
    let mut source =
        crate::ui::widgets::segmented::SegmentedControl::new(format!("{prefix}-source"))
            .size(crate::ui::widgets::actions::ControlSize::Xs);
    for choice in [
        SidechainSource::Auto,
        SidechainSource::Internal,
        SidechainSource::External,
    ] {
        source = source.segment(
            source_label(choice),
            settings.source == choice,
            select_source(cx, id, processor, choice),
        );
    }
    let [high_pass, low_pass, link] = sidechain_dials(id, processor);
    let effective = effective_source_text(effective);
    inspector_section_body()
        .child(inspector_caption(t!("Detector source")))
        .child(source)
        .when(unwired, |body| {
            body.child(
                div()
                    .id(format!("{prefix}-external-unwired"))
                    .aria_label(
                        t!("No external sidechain is connected; the detector currently hears silence")
                            .clone(),
                    )
                    .child(label(t!(
                        "No external sidechain is connected; the detector currently hears silence"
                    )))
                    .gpui_test_observe(),
            )
        })
        .child(
            // The observation row carries the reading as its accessible
            // name, so a test reads what a viewer sees.
            div()
                .id(format!("{prefix}-effective-source"))
                .aria_label(effective.clone())
                .child(detail(&t!("Effective source"), effective))
                .gpui_test_observe(),
        )
        .child(switch(
            format!("{prefix}-audition"),
            t!("Audition sidechain"),
            settings.audition,
            set_flag(id, processor, SidechainParameter::Audition),
            cx,
        ))
        .child(switch(
            format!("{prefix}-hpf"),
            t!("High-pass"),
            settings.hpf_enabled,
            set_flag(id, processor, SidechainParameter::HpfEnabled),
            cx,
        ))
        .child(switch(
            format!("{prefix}-lpf"),
            t!("Low-pass"),
            settings.lpf_enabled,
            set_flag(id, processor, SidechainParameter::LpfEnabled),
            cx,
        ))
        .child(dial_bank(shell, &[high_pass, low_pass, link], cx))
}

#[cfg(test)]
mod tests {
    // No `use super::*`: the pages prelude re-exports gpui's `test` attribute
    // macro, so under that glob the plain `#[test]` below would expand into
    // itself until the recursion limit.
    use super::{effective_source_text, sidechain_wired, source_index};
    use crate::service::{
        BuiltinState, CompressorState, DynamicsProcessor, GraphNodeState, GraphSnapshot, MixerState,
    };
    use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};
    use moiren_engine::processor::{EffectiveSource, SidechainSource};
    use moiren_i18n::t;

    /// One default state row for `node`.
    fn state_of(id: moiren_core::graph::NodeId, kind: NodeKind) -> GraphNodeState {
        GraphNodeState {
            id,
            label: "n".into(),
            gain: 1.,
            pan: 0.,
            mono: false,
            swap: false,
            mixer: MixerState::default(),
            compressor: CompressorState::default(),
            builtin: BuiltinState::for_kind(kind),
            source: None,
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        }
    }

    /// A candidate snapshot holding a stereo Source feeding nothing and a
    /// stereo Compressor nobody feeds.
    fn compressor() -> (
        GraphSnapshot,
        moiren_core::graph::NodeId,
        moiren_core::graph::NodeId,
    ) {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let compressor = graph.create_node(NodeKind::Compressor, 2).unwrap();
        let mut nodes = Vec::new();
        for node in graph.nodes() {
            nodes.push(state_of(node.id(), node.kind()));
        }
        let snapshot = GraphSnapshot {
            exports: Vec::new(),
            graph,
            nodes,
            candidate_revision: 1,
            active_revision: None,
            pending_revision: None,
            last_error: None,
            faults: Vec::new(),
            can_undo: false,
            can_redo: false,
            preparing_nodes: Vec::new(),
            plugin_state_generation: 0,
            plugin_revisions: std::collections::BTreeMap::new(),
            recording: Vec::new(),
            media: Vec::new(),
        };
        (snapshot, compressor, source)
    }

    #[test]
    fn an_unwired_sidechain_input_is_not_wired_and_a_feed_on_it_is() {
        let (mut snapshot, id, source) = compressor();
        let node = snapshot.graph.get_node(id).unwrap().clone();
        assert_eq!(node.inputs().len(), 2, "main input plus the sidechain");
        assert!(!sidechain_wired(&snapshot, &node));
        // A feed on the main input is not a sidechain feed.
        let source = snapshot.graph.get_node(source).unwrap().outputs()[0].id();
        let main = node.inputs()[0].id();
        snapshot
            .graph
            .connect(source, main, SendParams::default())
            .unwrap();
        let node = snapshot.graph.get_node(id).unwrap().clone();
        assert!(!sidechain_wired(&snapshot, &node));
        let sidechain = node.inputs()[1].id();
        snapshot
            .graph
            .connect(source, sidechain, SendParams::default())
            .unwrap();
        let node = snapshot.graph.get_node(id).unwrap().clone();
        assert!(sidechain_wired(&snapshot, &node));
    }

    #[test]
    fn the_effective_source_spells_the_engine_observation_and_dash_without_one() {
        // The three observations go through the catalog under their own
        // keys (the process-global locale is not pinned here); no reading
        // is the unknown dash, never a borrowed request.
        let internal = effective_source_text(Some(EffectiveSource::Internal));
        let external = effective_source_text(Some(EffectiveSource::External));
        let silent = effective_source_text(Some(EffectiveSource::ExternalSilent));
        assert_eq!(internal, t!("Internal").into_owned());
        assert_eq!(external, t!("External").into_owned());
        assert_eq!(silent, t!("External (silent)").into_owned());
        assert_ne!(internal, external);
        assert_ne!(external, silent);
        assert_eq!(effective_source_text(None), "—");
    }

    #[test]
    fn the_source_indices_match_the_edit_channel_documented_order() {
        assert_eq!(source_index(SidechainSource::Auto), 0);
        assert_eq!(source_index(SidechainSource::Internal), 1);
        assert_eq!(source_index(SidechainSource::External), 2);
    }

    /// One accessor per processor: each dynamics kind hands out exactly its
    /// own front end (the Compressor through `CompressorState`, the others
    /// through their builtin settings) and refuses every other processor's,
    /// and a kind without a detector has none at all.
    #[test]
    fn every_sidechain_kind_reads_its_settings_through_one_accessor() {
        let mut graph = LogicalGraph::new();
        for kind in [
            NodeKind::Compressor,
            NodeKind::Gate,
            NodeKind::Expander,
            NodeKind::Limiter,
            NodeKind::Ducker,
        ] {
            let id = graph.create_node(kind, 2).unwrap();
            let entry = state_of(id, kind);
            let processor = DynamicsProcessor::of_kind(kind).expect("a dynamics kind");
            let settings = processor
                .sidechain_on(kind, &entry)
                .expect("its sidechain settings");
            let expected_source = if kind == NodeKind::Ducker {
                SidechainSource::External
            } else {
                SidechainSource::Auto
            };
            assert_eq!(settings.source, expected_source);
            assert!(!settings.audition);
            // Every other processor's accessor on this kind is `None`: a
            // sidechain control never reads a neighbour's front end.
            for other in DynamicsProcessor::ALL {
                assert_eq!(
                    other.sidechain_on(kind, &entry).is_some(),
                    other == processor,
                    "{kind:?}: {other:?}"
                );
            }
        }
        // A kind without a detector front end resolves no processor and reads
        // no sidechain settings through its own kind.
        let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
        let entry = state_of(gain, NodeKind::Gain);
        assert!(DynamicsProcessor::of_kind(NodeKind::Gain).is_none());
        assert!(entry.sidechain(NodeKind::Gain).is_none());
    }
}
