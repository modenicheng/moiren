use super::*;
use crate::service::{BuiltinParameter, GraphEdit};
use crate::ui::pages::graph::graph_canvas::{CurveSpec, KnobControl};
use crate::ui::ports::InputMark;
use moiren_core::graph::NodeKind;

#[gpui_kit::test]
fn ducker_card_and_inspector_edit_the_same_fixed_depth(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let id = add_node(&view, cx, NodeKind::Ducker);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|node| node.node_id == Some(id))
        .unwrap();
    assert_eq!(card.input_ports.len(), 2);
    assert_eq!(card.input_ports[1].mark, InputMark::Sidechain);
    assert!(card.gain_reduction);
    assert!(matches!(card.curve, Some(CurveSpec::Ducker(_))));
    assert_eq!(card.knobs.len(), 2);
    assert_eq!(card.knobs[0].control, KnobControl::DuckerThreshold);
    let depth = card.knobs[1].control;
    assert_eq!(depth, KnobControl::DuckerDepth);
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let entry = state.snapshot.graph.node(id).unwrap();
        assert_eq!(depth.current(entry),12.);
        assert!(matches!(depth.edit(id, entry, 100.), Some(GraphEdit::SetBuiltinParameter {node, parameter: BuiltinParameter::DuckerDepth, value: 60.}) if node == id));
        assert_eq!(state.detector_levels.amplitude(id), None);
        assert_eq!(state.node_reductions.reading_db(id), None);
    });
    cx.update(|window, cx| {
        assert!(window.find("dynamics-curve").visible());
        for key in [
            "ducker-threshold-dial",
            "ducker-depth-dial",
            "ducker-attack-dial",
            "ducker-hold-dial",
            "ducker-release-dial",
        ] {
            assert!(window.find(key).visible(), "{key}");
        }
        assert!(window.try_find("ducker-hysteresis-dial").is_none());
        window.click("ducker-depth", cx);
        window.render_frame(cx);
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |input, cx| {
                input.set_value("18 dB", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|entry| entry.builtin.ducker())
            .is_some_and(|s| s.depth_db == 18.)
    });
    render(cx);
    cx.update(|window, cx| {
        // Free the channel strip's vertical space before exercising the last row.
        window.click("inspector-channel-strip-toggle", cx);
        window.render_frame(cx);
        window.click("inspector-ducker-advanced-toggle", cx);
        window.render_frame(cx);
    });
    // The harness window is the test display's 1920 x 1080 (a `resize` here
    // never reaches the platform), and with the 12 px text roles the Ducker
    // column — 28 px read-only rows, 16 px captions — is taller than the
    // inspector viewport. Scroll the panel to its end, as a user would,
    // before checking the Advanced group's last row.
    view.update(cx, |shell, cx| {
        shell
            .inspector
            .read(cx)
            .scroll
            .set_offset(point(px(0.), px(-2000.)));
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        for key in [
            "ducker-hysteresis-dial",
            "ducker-link-dial",
            "ducker-hpf-freq-dial",
            "ducker-lpf-freq-dial",
        ] {
            assert!(window.find(key).visible(), "{key}");
        }
    });
    finish_service(runtime);
}
