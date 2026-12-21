// Shared fixtures and helpers for the mixer page tests.
use super::*;

pub(super) fn poll(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    wait_until(Duration::from_secs(2), || {
        let pending = view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).pending_request
        });
        cx.update(|window, cx| window.render_frame(cx));
        !pending
    });
}

/// Clicks one editable readout and asserts its editor opened.
pub(super) fn open_editor(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    element: SharedString,
    editing: impl Fn(&StudioShell) -> Option<NodeId>,
) -> NodeId {
    cx.update(|window, cx| window.click(element, cx));
    view.update(cx, |shell, _| editing(shell).expect("editor must open"))
}

/// Types into an open editor and presses Enter; Enter runs the family's
/// subscription synchronously, then the shell re-renders past the dispatch.
pub(super) fn type_and_commit(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    input: &Entity<gpui_kit::component::input::InputState>,
    text: &str,
) {
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
    });
    poll(view, cx);
}

/// Makes the window active so real focus changes dispatch `Focus`/`Blur`
/// events: headless windows start inactive, and gpui blanks the focus paths
/// of the focus event for inactive windows, so `window.blur()` alone would
/// reach no listener.
pub(super) fn activate_window(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

/// Types into an open editor and blurs it for real: the frame render turns
/// the focus loss into the input's `Blur` event, which runs the family's
/// commit subscription exactly like Enter does. One frame is drawn while the
/// editor holds focus first — gpui dispatches focus events on focus-path
/// changes between rendered frames, so the editor must appear focused in a
/// rendered frame before the loss can be observed.
pub(super) fn type_and_blur(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    input: &Entity<gpui_kit::component::input::InputState>,
    text: &str,
) {
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        window.render_frame(cx);
        window.blur(cx);
        window.render_frame(cx);
    });
    poll(view, cx);
}

pub(super) fn readout_of(id: NodeId) -> SharedString {
    SharedString::from(format!("strip-readout-{id:?}"))
}

pub(super) fn show_mixer(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
}

pub(super) fn add_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    kind: NodeKind,
    channels: usize,
) -> NodeId {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::AddNode { kind, channels },
            ));
        });
    });
    poll(view, cx);
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .nodes
            .last()
            .expect("node appended")
            .id
    })
}

/// Opens a strip's input dropdown and waits until it registers in a completed
/// frame. One click + one frame is an assumption, not a guarantee: springs and
/// the meter pump run on real time while the test clock parks, so the strip
/// layout can shift between the click's own frames and the press can land
/// beside the button's hitbox — eaten silently, with the dropdown never
/// opening. Re-issuing the click is idempotent (the open handler only ever
/// sets the same popover), so click until the dropdown registers, bounded.
pub(super) fn open_input_dropdown(cx: &mut VisualTestContext, node: NodeId) {
    wait_until(Duration::from_secs(2), || {
        cx.update(|window, cx| {
            window.click(SharedString::from(format!("input-add-{node:?}")), cx);
            window.render_frame(cx);
            window
                .try_find(SharedString::from(format!("input-popover-{node:?}")))
                .is_some()
        })
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-popover-{node:?}")))
            .bounds();
    });
}

/// Opens the mixer page over a running full-scale session: the fake backend
/// keeps publishing 0 dBFS windows (nothing pauses it), so each frame pumps a
/// fresh overloading window — the user's condition while clicking a lit lamp.
pub(super) fn live_mixer_with_levels(
    cx: &mut TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    crate::service::ServiceRuntime,
    NodeId,
) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| crate::ui::state::UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1024.), px(720.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    settle_panels(cx);
    (view, cx, runtime, node)
}

/// Pumps one published window and paints it.
pub(super) fn pump_frame(cx: &mut VisualTestContext) {
    std::thread::sleep(Duration::from_millis(20));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

/// One wired input of a strip under test: the edge's id and its route.
pub(super) type WiredInput = (EdgeId, (PortId, PortId));

/// A fresh Compressor strip fed by the default session's Source on the
/// inputs `main` and `sidechain` name (one output may fan out to both).
/// The connects go straight through the candidate graph — the dropdown
/// cannot reach a sidechain port. Returns the strip and, per wired input,
/// that edge's id and route.
pub(super) fn feed_compressor(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    main: bool,
    sidechain: bool,
) -> (NodeId, Option<WiredInput>, Option<WiredInput>) {
    let compressor = add_node(view, cx, NodeKind::Compressor, 2);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            // The port ids are read before the first edit goes out: they
            // are plain values, so nothing borrowed from the snapshot is
            // held across a dispatch.
            let (out, destinations) = {
                let graph = &state.snapshot.graph.graph;
                let source = graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Source)
                    .expect("default session has a source");
                let outputs = graph.get_node(source.id()).unwrap().outputs();
                let inputs = graph.get_node(compressor).unwrap().inputs();
                (outputs[0].id(), [inputs[0].id(), inputs[1].id()])
            };
            for (wanted, destination) in [main, sidechain].into_iter().zip(destinations) {
                if wanted {
                    state.dispatch(crate::service::AppRequest::EditGraph(
                        crate::service::GraphEdit::Connect {
                            source: out,
                            destination,
                        },
                    ));
                }
            }
        });
    });
    poll(view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let inputs = graph.get_node(compressor).unwrap().inputs();
        let wired = |index: usize| {
            graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == inputs[index].id())
                .map(|edge| (edge.id(), (edge.src_port(), edge.dst_port())))
        };
        (compressor, wired(0), wired(1))
    })
}
