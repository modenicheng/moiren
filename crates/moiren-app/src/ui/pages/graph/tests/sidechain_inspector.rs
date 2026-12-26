//! The sidechain section of the four dynamics kinds (design 27, S3c-3) and
//! the Gate's Duck switch: every control edits the candidate request over
//! the realtime parameter channel, the unwired-External warning follows the
//! candidate graph, the effective source row reads `—` while the graph is
//! idle (never a guess from the request), and the card wears its audition
//! badge off the same flag the cached canvas world carries.

use super::*;
use crate::service::{DynamicsProcessor, GraphEdit, GraphSnapshot};
use crate::ui::pages::graph::graph_canvas::CurveSpec;
use moiren_core::graph::{NodeId, NodeKind, SendParams};
use moiren_engine::processor::{SidechainSettings, SidechainSource};

fn select(view: &Entity<StudioShell>, cx: &mut VisualTestContext, id: NodeId) {
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
}

fn sidechain_settings(graph: &GraphSnapshot, id: NodeId) -> Option<SidechainSettings> {
    let kind = graph.kind_of(id)?;
    let processor = DynamicsProcessor::of_kind(kind)?;
    processor.sidechain_on(kind, graph.node(id)?).copied()
}

fn source_edit(request: &crate::service::AppRequest) -> bool {
    matches!(
        request,
        crate::service::AppRequest::EditGraph(GraphEdit::SetSidechainParameter {
            parameter: crate::service::SidechainParameter::Source,
            ..
        })
    )
}

#[gpui_kit::test]
fn compressor_sidechain_section_edits_the_request_and_the_card_wears_the_audition(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(2200.)));
    let id = add_node(&view, cx, NodeKind::Compressor);
    select(&view, cx, id);
    // The section is open by default and its controls sit under their
    // processor-prefixed ids: three source segments, the audition and filter
    // switches, and the three sidechain dials.
    cx.update(|window, cx| {
        window.render_frame(cx);
        for key in [
            "inspector-sidechain-toggle",
            "compressor-source-0",
            "compressor-source-1",
            "compressor-source-2",
            "compressor-audition",
            "compressor-hpf",
            "compressor-lpf",
            "compressor-hpf-freq-dial",
            "compressor-lpf-freq-dial",
            "compressor-link-dial",
        ] {
            assert!(window.find(key).visible(), "{key}");
        }
        // Auto is the request and nothing is wired: no warning yet. The graph
        // is idle, so the effective source is unknown rather than "Internal".
        assert!(window.try_find("compressor-external-unwired").is_none());
        assert_eq!(
            window.find("compressor-effective-source").label(),
            Some("—")
        );
        window.click("compressor-source-2", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        sidechain_settings(graph, id)
            .is_some_and(|settings| settings.source == SidechainSource::External)
    });
    let warning =
        moiren_i18n::t!("No external sidechain is connected; the detector currently hears silence")
            .into_owned();
    cx.update(|window, cx| {
        window.render_frame(cx);
        // External with nothing on the sidechain input: the weak warning,
        // and still no observation to show.
        assert_eq!(
            window.find("compressor-external-unwired").label(),
            Some(warning.as_str())
        );
        assert_eq!(
            window.find("compressor-effective-source").label(),
            Some("—")
        );
        window.click("compressor-audition", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        sidechain_settings(graph, id).is_some_and(|settings| settings.audition)
    });
    // The card wears the badge: the freshly projected world and the cached
    // world the canvas paints from agree, so flipping the switch repaints
    // the cached card instead of replaying a stale one.
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(id))
        .expect("the compressor card");
    assert!(card.audition_sidechain);
    assert!(matches!(card.curve, Some(CurveSpec::Dynamics(_))));
    let cached = view.read_with(cx, |shell, _| {
        shell.graph_view.world_cache.as_ref().and_then(|cache| {
            cache
                .world
                .nodes
                .iter()
                .find(|card| card.node_id == Some(id))
                .map(|card| card.audition_sidechain)
        })
    });
    assert_eq!(
        cached,
        Some(true),
        "the cached canvas must carry the audition flag or its layer never paints the badge"
    );
    // Pressing the already-selected segment is not an edit: no source edit
    // reaches the service, and the candidate revision holds still.
    let source_edits = |cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .dispatched
                .iter()
                .filter(|it| source_edit(it))
                .count()
        })
    };
    let before = source_edits(cx);
    let revision = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.candidate_revision
    });
    cx.update(|window, cx| {
        window.click("compressor-source-2", cx);
        window.render_frame(cx);
    });
    crate::ui::shell::test_harness::poll_until_idle(&view, cx);
    assert_eq!(
        source_edits(cx),
        before,
        "re-selecting External must not dispatch"
    );
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.state.read(cx).snapshot.graph.candidate_revision,
            revision
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn gate_duck_switch_rides_its_own_edit_and_the_card_curve_flips(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(2200.)));
    let gate = add_node(&view, cx, NodeKind::Gate);
    select(&view, cx, gate);
    cx.update(|window, cx| {
        window.render_frame(cx);
        // The Gate's own switch sits beside its dials, and the Gate mounts
        // the same sidechain section as the rest.
        assert!(window.find("gate-duck").visible());
        assert!(window.find("gate-source-0").visible());
        window.click("gate-duck", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(gate)
            .and_then(|entry| entry.builtin.gate())
            .is_some_and(|settings| settings.duck)
    });
    // Duck is a plain boolean on the candidate settings (R-at): it travels
    // as `SetGateDuck`, not as a float builtin parameter.
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        assert!(
            state.dispatched.iter().any(|request| matches!(
                request,
                crate::service::AppRequest::EditGraph(GraphEdit::SetGateDuck {
                    node,
                    enabled: true
                }) if *node == gate
            )),
            "the switch must dispatch SetGateDuck"
        );
        assert!(
            state
                .snapshot
                .graph
                .node(gate)
                .and_then(|entry| entry.builtin.gate())
                .is_some_and(|settings| settings.duck)
        );
    });
    // The card's transfer curve mirrors the mode: a ducking gate attenuates
    // above its threshold instead of below it, and the card wears no
    // audition badge for it.
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(gate))
        .expect("the gate card");
    let Some(CurveSpec::Dynamics(curve)) = &card.curve else {
        panic!("missing gate transfer curve");
    };
    assert!(
        curve.transfer_db(-10.) < -10.,
        "a duck attenuates a loud detector"
    );
    assert!(
        (curve.transfer_db(-60.) - -60.).abs() < 1e-9,
        "and passes a quiet one"
    );
    assert!(!card.audition_sidechain);
    finish_service(runtime);
}

#[gpui_kit::test]
fn a_feed_on_the_sidechain_input_clears_the_unwired_warning(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1400.))));
    let limiter = add_node(&view, cx, NodeKind::Limiter);
    select(&view, cx, limiter);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("limiter-source-2", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        sidechain_settings(graph, limiter)
            .is_some_and(|settings| settings.source == SidechainSource::External)
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("limiter-external-unwired").visible());
    });
    // Wire the rig's Source into the limiter's sidechain input: the warning
    // is a candidate routing fact, so it clears on the edit alone, before
    // anything runs.
    let (source, source_out, sidechain) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        let source = graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .expect("the rig's source")
            .id();
        let source_out = graph.graph.get_node(source).expect("source node").outputs()[0].id();
        let sidechain = graph.graph.get_node(limiter).expect("the limiter").inputs()[1].id();
        (source, source_out, sidechain)
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(GraphEdit::Connect {
                source: source_out,
                destination: sidechain,
            }))
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src() == source && edge.dst_port() == sidechain)
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("limiter-external-unwired").is_none(),
            "a wired sidechain input has nothing to warn about"
        );
        // The request itself is untouched by the wiring.
        assert!(window.find("limiter-source-2").visible());
    });
    // The edit used the default send parameters: a standard edge.
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.dst_port() == sidechain)
            .expect("the sidechain edge");
        assert_eq!(*edge.params(), SendParams::default());
    });
    finish_service(runtime);
}
