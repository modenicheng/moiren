use super::*;
use crate::service::{BuiltinParameter, GraphEdit};
use crate::ui::pages::graph::graph_canvas::{CurveSpec, KnobControl};
use crate::ui::ports::InputMark;
use moiren_core::graph::NodeKind;

#[gpui_kit::test]
fn expander_card_and_inspector_edit_the_same_ratio(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1400.))));
    let id = add_node(&view, cx, NodeKind::Expander);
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
    let Some(CurveSpec::Dynamics(curve)) = &card.curve else {
        panic!("missing expander transfer curve");
    };
    // Default 2:1 expansion below -40 dBFS, 6 dB knee and 24 dB range.
    assert_eq!(curve.transfer_db(-30.), -30.);
    assert_eq!(curve.transfer_db(-40.), -40.75);
    assert_eq!(curve.transfer_db(-50.), -60.);
    assert_eq!(curve.transfer_db(-80.), -104.);
    assert_eq!(card.knobs.len(), 2);
    assert_eq!(card.knobs[0].control, KnobControl::ExpanderThreshold);
    let ratio = card.knobs[1].control;
    assert_eq!(ratio, KnobControl::ExpanderRatio);
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let entry = state.snapshot.graph.node(id).unwrap();
        assert_eq!(ratio.current(entry),2.);
        assert!(matches!(ratio.edit(id, entry, 100.), Some(GraphEdit::SetBuiltinParameter {node, parameter: BuiltinParameter::ExpanderRatio, value: 20.}) if node == id));
        assert_eq!(state.detector_levels.amplitude(id), None);
        assert_eq!(state.node_reductions.reading_db(id), None);
    });
    cx.update(|window, cx| {
        assert!(window.find("dynamics-curve").visible());
        for key in [
            "expander-threshold-dial",
            "expander-ratio-dial",
            "expander-attack-dial",
            "expander-hold-dial",
            "expander-release-dial",
            "expander-range-dial",
            "expander-knee-dial",
        ] {
            assert!(window.find(key).visible(), "{key}");
        }
        assert!(window.try_find("expander-duck").is_none());
        window.click("expander-ratio", cx);
        window.render_frame(cx);
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |input, cx| {
                input.set_value("4:1", window, cx);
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
            .and_then(|entry| entry.builtin.expander())
            .is_some_and(|s| s.ratio == 4.)
    });
    finish_service(runtime);
}
