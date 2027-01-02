use super::*;

/// Meter motion on the graph page must not rebuild the cached page content
/// or chrome: every drawn frame rebuilds the shell's root element, and that
/// rebuild must splice the cached graph page (projection, library, toolbar)
/// instead of re-projecting. The meter frame still pumps per frame, real
/// edits still invalidate the cache, and the loop stands down under the
/// settings overlay.
#[gpui_kit::test]
fn graph_meter_animation_does_not_rebuild_the_cached_page(cx: &mut gpui_kit::TestAppContext) {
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
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| {
        assert!(
            !window.is_a11y_active(),
            "this regression measures the accessibility-inactive cache path"
        );
        window.render_frame(cx);
    });
    // Live publications must arm the graph meter frame before steady-state
    // measurements begin.
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    // The panels' opening springs animate against the shell; let them settle
    // before measuring so only the meter frame can request frames.
    wait_for_graph_panels_to_settle(cx);
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let before = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (trace.graph_renders, trace.graph_frames)
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    let after = view.read_with(cx, |shell, _| {
        assert!(
            shell.metering.node_meter_points.borrow().contains(&node),
            "graph meter demand must survive animation-only frames"
        );
        let trace = shell.trace.borrow();
        (trace.graph_renders, trace.graph_frames)
    });
    // Every drawn frame rebuilds the shell's root element (GPUI lays the
    // root out from scratch); the isolation contract is that this rebuild
    // splices the cached page content instead of re-projecting the graph.
    // The toolbar and status bar rebuild every frame by necessity: their
    // window drag regions must re-register their hitboxes per frame (the
    // splice does not replay window-control registrations).
    assert_eq!(
        after.0, before.0,
        "meter animation must not rebuild the cached graph page"
    );
    assert!(
        after.1 >= before.1 + 10,
        "the graph meter frame must actually pump per frame"
    );

    // A real state change still invalidates the cached page.
    view.update(cx, |shell, cx| {
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders) > after.0,
        "a selection change must still re-render the graph page"
    );

    // The settings overlay must stop the meter frame loop.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Settings {
            resume: shell.presentation.workspace.page(),
        };
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "settings must stop the graph meter frame loop"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn settings_blocks_graph_frame_demand_and_cancel_clears_inspector_drags(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, moiren_core::graph::NodeKind::Eq);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Settings {
            resume: pages::Page::Graph,
        };
        shell.graph_gestures.pan_grab = Some((0., 0.));
        assert!(
            !shell.frames_wanted(cx),
            "settings must not pump hidden graph gestures"
        );

        let drag = crate::ui::inspector::dials::EqDrag {
            node,
            band: 0,
            gain_adjustable: true,
            frequency_hz: 1000.,
            gain_db: 0.,
            last_pos: point(px(0.), px(0.)),
        };
        let dyn_drag = crate::ui::inspector::dials::DynamicsDrag {
            node,
            primary: -18.,
            secondary: 4.,
            last_pos: point(px(0.), px(0.)),
        };
        shell.inspector.update(cx, |inspector, _| {
            inspector.dials.eq_drag = Some(drag);
            inspector.dials.dynamics_drag = Some(dyn_drag);
        });
        shell.cancel_active_gesture(cx);
        let inspector = shell.inspector.read(cx);
        assert!(inspector.dials.eq_drag.is_none());
        assert!(inspector.dials.dynamics_drag.is_none());
        assert!(shell.graph_gestures.pan_grab.is_none());
    });
    finish_service(runtime);
}

/// A cached view replays last frame's paint operations on cache hits, so the
/// bars the cached canvas painted stand still there. The meter frame's
/// overlay must repaint them from live ballistics on every animation-only
/// frame: its paint counter advances with the pump, the cached page stays
/// flat, and the display ballistics keep decaying into what it paints.
#[gpui_kit::test]
fn graph_meter_frame_repaints_node_bars_across_animation_only_frames(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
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
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state.node_meters.raw_levels(node).is_some()
                && state.node_meters.channel_levels(node).is_some()
        })
    });
    // The panels' opening springs animate against the shell; let them settle
    // before measuring so only the meter frame can request frames.
    wait_for_graph_panels_to_settle(cx);
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    // Stop the source so the measured hold is the delivery-gap semantics,
    // not fresh publications resetting the bar upward.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    // A render already in flight when the pause lands still delivers a
    // window: wait until the backend has stayed quiet for the drain window.
    let mut rendered = backend_state.render_history.lock().unwrap().len();
    let mut quiet_since = Instant::now();
    wait_until(Duration::from_secs(2), || {
        let count = backend_state.render_history.lock().unwrap().len();
        if count != rendered {
            rendered = count;
            quiet_since = Instant::now();
        }
        quiet_since.elapsed() >= Duration::from_millis(20)
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let (bar_before, paints_before, renders_before) = view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        (
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            trace.graph_meter_paints,
            trace.graph_renders,
        )
    });
    // Let real time pass across pumped frames: a stalled publisher ingests
    // no windows, so the delivery-gap semantics hold the bar.
    let hold_until = Instant::now() + Duration::from_millis(30);
    wait_until(Duration::from_secs(2), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        Instant::now() >= hold_until
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        assert!(
            trace.graph_meter_paints >= paints_before + 10,
            "the meter frame must repaint the node bars per animation frame"
        );
        assert_eq!(
            trace.graph_renders, renders_before,
            "bar motion must not rebuild the cached graph page"
        );
        // A stalled publisher ingests no windows, so the delivery-gap
        // semantics hold the bar: the frames above still repaint it (see
        // the paint count) without reading the stall as a level dip.
        assert_eq!(
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            bar_before,
            "a publisher stall must hold the bar instead of reading as a dip"
        );
    });
    finish_service(runtime);
}

/// The analyzer's curve is live pixels like the bars: the meter frame
/// repaints it on every animation-only frame while the cached page stays
/// flat, and once the publisher stalls past the stale fence the curve parks
/// at the floor so the loop can stand down.
#[gpui_kit::test]
fn graph_spectrum_curve_repaints_across_animation_only_frames_and_parks_when_stale(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{
        AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceGraph, ServiceRuntime,
        SessionPhase, SessionSpec,
    };
    use moiren_core::graph::NodeKind;
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    // Splice an analyzer between the source and the sink of the default graph.
    let mut graph = ServiceGraph::default();
    graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::SpectrumAnalyzer,
            channels: 2,
        })
        .unwrap();
    let snapshot = graph.snapshot();
    let find = |kind| {
        snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
    };
    let (source, analyzer, sink) = (
        find(NodeKind::Source),
        find(NodeKind::SpectrumAnalyzer),
        find(NodeKind::Sink),
    );
    let final_edge = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink.id())
        .unwrap()
        .id();
    graph.edit(GraphEdit::Disconnect(final_edge)).unwrap();
    graph
        .edit(GraphEdit::Connect {
            source: source.outputs()[0].id(),
            destination: analyzer.inputs()[0].id(),
        })
        .unwrap();
    graph
        .edit(GraphEdit::Connect {
            source: analyzer.outputs()[0].id(),
            destination: sink.inputs()[0].id(),
        })
        .unwrap();
    let spectrum = analyzer.id();
    // Pin the transform to 2048 points: the leakage shoulder asserted below
    // needs the DC bins on the display grid, and at the 8192-point default
    // they sit below its 19.7 Hz floor.
    graph
        .edit(GraphEdit::SetBuiltin {
            node: spectrum,
            state: crate::service::BuiltinState::SpectrumAnalyzer(
                moiren_engine::spectrum::SpectrumSettings {
                    fft_size: 2048,
                    hop_frames: 1024,
                },
            ),
        })
        .unwrap();
    let snapshot = graph.snapshot();
    handle
        .try_request(AppRequest::ReplaceGraph {
            graph: snapshot.graph,
            nodes: snapshot.nodes,
        })
        .unwrap();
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
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    // The fitted camera registers the analyzer as visible; its demand
    // reaches the engine through the bridge, and the first relayed window
    // projects a curve.
    wait_until(Duration::from_secs(5), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_spectra.curve(spectrum).is_some()
        })
    });
    // The panels' opening springs animate against the shell; let them settle
    // before measuring so only the meter frame can request frames.
    wait_for_graph_panels_to_settle(cx);
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    // The measurement loop below requires the analyzer to be in motion when
    // it starts: a fed-but-slow moment on a loaded runner can let the decay
    // reach rest right at the boundary, and then the arbiter legitimately
    // parks the meter frame and the per-frame repaint assertion fails
    // without any product change. Gate on confirmed motion instead.
    wait_until(Duration::from_secs(5), || {
        view.read_with(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .node_spectra
                .curve(spectrum)
                .is_some_and(|_| !state.node_spectra.at_rest())
        })
    });
    let (paints_before, renders_before) = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (trace.graph_meter_paints, trace.graph_renders)
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        assert!(
            trace.graph_meter_paints >= paints_before + 10,
            "the meter frame must repaint the analyzer per animation frame"
        );
        assert_eq!(
            trace.graph_renders, renders_before,
            "curve motion must not rebuild the cached graph page"
        );
        let curve = state.node_spectra.curve(spectrum).expect("live curve");
        assert_eq!(
            curve.points.len(),
            481,
            "four samples per 1/12-octave band at 48 kHz"
        );
        assert!(!state.node_spectra.at_rest(), "a fed analyzer is in motion");
        // The fixture feeds DC: at 2048 points the first bin (23.4 Hz)
        // carries the Hann leakage near full scale, and points
        // below the transform's resolution integrate over the resolution
        // bandwidth (Hann ENBW, 35.2 Hz) around themselves: the points
        // whose window fully contains that bin read its level together,
        // then the analysis filter's response rolls off monotonically —
        // a smooth shoulder, never the nearest-bin staircase.
        assert!(
            (-6. ..=0.).contains(&f64::from(curve.points[0])),
            "the DC leakage reads at its bin: {}",
            curve.points[0]
        );
        assert!(
            (curve.points[0] - curve.points[24]).abs() < 0.05,
            "the flat top holds every point whose window contains the bin: {:?}",
            &curve.points[..=24]
        );
        assert!(
            curve.points[24] > curve.points[36] && curve.points[36] > curve.points[52],
            "the shoulder rolls off continuously: {:?}",
            &curve.points[24..=52]
        );
        assert_eq!(
            curve.points[72],
            crate::ui::monitoring::SPECTRUM_FLOOR_DB,
            "past the leakage skirt the curve rests: {:?}",
            &curve.points[64..=80]
        );
        assert!(curve.points[480] <= -90., "high end {}", curve.points[480]);
    });
    // A stalled publisher: once no window lands past the stale fence the
    // curve blanks and parks, exactly as the bars do.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| shell.state.read(cx).node_spectra.at_rest())
    });
    finish_service(runtime);
}

/// HC-9: meter demand must follow the user's camera. Zooming until only one
/// node is on screen must drop the off-screen node from the demand set,
/// release its level subscription once the grace elapses, keep the on-screen
/// node subscribed, and restore both when the camera returns to fit.
#[gpui_kit::test]
fn zoomed_graph_camera_releases_offscreen_meter_demand_and_fit_restores_it(
    cx: &mut gpui_kit::TestAppContext,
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
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let (near, far) = (
        snapshot.graph.graph.nodes()[0].id(),
        snapshot.graph.graph.nodes()[1].id(),
    );
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        // Park the second node far from the default layout so a 1:1 camera
        // centered on the first node leaves it thousands of pixels outside.
        shell
            .graph_view
            .node_positions
            .insert(far, (40_000., 40_000.));
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    // The fit camera shows every node, so both topics are demanded and their
    // subscriptions go live on the running session's publications.
    let topics = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            let snapshot = &shell.state.read(cx).snapshot;
            (
                snapshot.signal_topics.node_levels[&near].clone(),
                snapshot.signal_topics.node_levels[&far].clone(),
            )
        })
    };
    let (near_topic, far_topic) = topics(&view, cx);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        near_topic.business_subscribers() > 0 && far_topic.business_subscribers() > 0
    });
    // Zoom 1:1 onto the first node's card. The interaction handlers all end
    // in a camera mutation plus notify; driving the shell camera directly
    // exercises the same rebuild path.
    let bounds = render(cx);
    let (pan_x, pan_y) = view.update(cx, |shell, cx| {
        let world = CanvasWorld::positioned(
            &shell.state.read(cx).snapshot,
            &shell.graph_view.node_positions,
            &shell.graph_view.source_classes,
        );
        let card = crate::ui::pages::graph::graph_canvas::NodeLayout::new(&world.nodes[0]).card;
        (
            f32::from(bounds.size.width) / 2. - (card.origin.x + card.size.width / 2.),
            f32::from(bounds.size.height) / 2. - (card.origin.y + card.size.height / 2.),
        )
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x,
            pan_y,
            zoom: 1.,
            adjusted: true,
        };
        cx.notify();
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        let points = shell.metering.node_meter_points.borrow();
        assert!(points.contains(&near), "on-screen node stays demanded");
        assert!(
            !points.contains(&far),
            "off-screen node must leave the demand set on the zoomed rebuild"
        );
    });
    // Past the 750 ms subscription grace the off-screen node's topic must
    // hold no business subscribers while the on-screen node keeps its
    // subscription polled. Drive pumps in the wait loop because the closure
    // sees no display frames.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        far_topic.business_subscribers() == 0 && near_topic.business_subscribers() > 0
    });
    // Back to fit: the auto-fit camera shows every node again and both
    // subscriptions return.
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.adjusted = false;
        cx.notify();
    });
    render(cx);
    let (near_topic, far_topic) = topics(&view, cx);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        near_topic.business_subscribers() > 0 && far_topic.business_subscribers() > 0
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_hud_overlays_register_their_rects_for_the_meter_frame(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let canvas = render(cx);
    let handle = cx.update(|window, _| window.find("library-toggle").bounds());
    let rects = view.read_with(cx, |shell, _| shell.graph_view.overlays.rects());
    assert_eq!(
        rects.len(),
        3,
        "toolbar, overview, library handle: {rects:?}"
    );
    let contains = |rect: &Bounds<Pixels>, target: Bounds<Pixels>| {
        rect.contains(&target.origin)
            && rect.contains(&(target.origin + point(target.size.width, target.size.height)))
    };
    // The editing toolbar sits 12 px inside the canvas's top-left corner
    // and spans its five controls.
    let toolbar = rects
        .iter()
        .find(|rect| {
            (f32::from(rect.origin.x - canvas.origin.x) - 12.).abs() <= 3.
                && (f32::from(rect.origin.y - canvas.origin.y) - 12.).abs() <= 3.
        })
        .unwrap_or_else(|| panic!("no toolbar rect near the canvas corner in {rects:?}"));
    assert!(f32::from(toolbar.size.width) > 150. && f32::from(toolbar.size.height) < 60.);
    // The overview hugs the canvas's bottom-right corner at its fixed width.
    let overview = rects
        .iter()
        .find(|rect| {
            let right = rect.origin.x + rect.size.width;
            let bottom = rect.origin.y + rect.size.height;
            (f32::from(canvas.origin.x + canvas.size.width - right) - 12.).abs() <= 3.
                && (f32::from(canvas.origin.y + canvas.size.height - bottom) - 12.).abs() <= 3.
        })
        .unwrap_or_else(|| panic!("no overview rect at the canvas's bottom-right in {rects:?}"));
    assert!(
        (f32::from(overview.size.width) - 164.).abs() <= 4.,
        "{overview:?}"
    );
    // The library's protruding handle is the third overlay; its rect wraps
    // the handle whole, border included, with the pixel of clearance the
    // meter frame keeps from every overlay.
    assert!(
        rects.iter().any(|rect| contains(rect, handle)),
        "no rect wraps the handle {handle:?}: {rects:?}"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_hovering_a_faulted_card_tracks_it_for_the_tooltip(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{GraphFault, GraphSubject};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    // A fault naming the first node, delivered the way the service does.
    let target = view.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        let id = snapshot.graph.graph.nodes()[0].id();
        Arc::make_mut(&mut snapshot.graph).faults.push(GraphFault {
            subject: GraphSubject::Node(id),
            cause: "Output endpoint unavailable".into(),
            hint: Some("Choose another output".into()),
        });
        shell
            .state
            .update(cx, |state, _| state.snapshot = Arc::new(snapshot));
        cx.notify();
        id
    });
    settle_panels(cx);
    // The projection carries the fault text for the tooltip, not only the
    // outline flag.
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(target))
        .expect("faulted node projected");
    assert!(frame.world.nodes[index].faulted);
    assert_eq!(
        frame.world.nodes[index].faults,
        vec![crate::ui::pages::graph::graph_canvas::CardFault {
            cause: "Output endpoint unavailable".into(),
            hint: Some("Choose another output".into()),
        }]
    );
    // An idle move over the card tracks it; the frame the notify draws
    // paints the tooltip through the meter layer.
    cx.simulate_mouse_move(node_position(&frame, index), None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_node),
        Some(target)
    );
    render(cx);
    // Leaving every card clears it again.
    let empty = frame.bounds.origin + point(px(6.), frame.bounds.size.height - px(6.));
    cx.simulate_mouse_move(empty, None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_node),
        None
    );
    finish_service(runtime);
}

/// == audit A-1: gesture frames must not rebuild the cached page ==
/// One cache-isolated frame (the helpers below refresh the whole window,
/// which rebuilds every panel regardless of the caches).
pub(super) fn census_shapes(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.graph_view.shapes.borrow().shapes)
}

fn gesture_paints(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.trace.borrow().graph_gesture_paints)
}

/// A card drag paints the dragged selection through the hot layer at the
/// gesture's live offset: the page key freezes for the whole drag (positions
/// commit only at release), so drag frames replay the cached canvas while
/// the gesture overlay paints — exactly one rebuild at drag start (the
/// cached canvas hides the dragged entities), zero through the moves, one at
/// release (the offset commits and the cached canvas paints the settled
/// cards).
#[gpui_kit::test]
fn node_drag_frames_rebuild_nothing_and_paint_through_the_hot_layer(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (400., 300.));
        cx.notify();
    });
    render(cx);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .expect("projected card");
    let grab = node_position(&frame, index);
    // Alt bypasses snapping so the drag never crosses a snap target (a
    // guide transition legitimately rebuilds — it is not a gesture frame).
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    render(cx);
    let baseline_renders = view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders);
    let stored = view.read_with(cx, |shell, _| shell.graph_view.node_positions[&node]);
    let baseline_rebuilds = controls_rebuilds(&view, cx);
    let baseline_paints = gesture_paints(&view, cx);
    for step in 1..=6u32 {
        cx.simulate_mouse_move(
            point(
                px(f32::from(grab.x) + step as f32 * 8.),
                px(f32::from(grab.y) + step as f32 * 5.),
            ),
            Some(MouseButton::Left),
            alt,
        );
        cached_frame(cx);
    }
    let offset = view.read_with(cx, |shell, _| shell.graph_gestures.node_drag_offset);
    let mid_rebuilds = controls_rebuilds(&view, cx);
    let mid_paints = gesture_paints(&view, cx);
    let mid_positions = view.read_with(cx, |shell, _| shell.graph_view.node_positions[&node]);
    assert!(
        offset.0.abs() > 1. || offset.1.abs() > 1.,
        "the drag carries a live offset: {offset:?}"
    );
    assert_eq!(
        mid_rebuilds, baseline_rebuilds,
        "drag frames must not rebuild the cached page"
    );
    assert!(
        mid_paints >= baseline_paints + 6,
        "the gesture overlay must paint per drag frame"
    );
    assert_eq!(
        mid_positions, stored,
        "positions stay frozen during the drag"
    );
    cx.simulate_mouse_up(
        point(px(f32::from(grab.x) + 48.), px(f32::from(grab.y) + 30.)),
        MouseButton::Left,
        alt,
    );
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_gestures.node_drag_offset,
            (0., 0.),
            "the offset resets with the gesture"
        );
        let committed = shell.graph_view.node_positions[&node];
        assert!(
            (committed.0 - (stored.0 + offset.0)).abs() < 0.01
                && (committed.1 - (stored.1 + offset.1)).abs() < 0.01,
            "release commits the offset: {committed:?} vs {:?}",
            (stored.0 + offset.0, stored.1 + offset.1)
        );
        assert!(
            shell.trace.borrow().graph_renders > baseline_renders,
            "the release must repaint the cached canvas at the settled cards"
        );
    });
    finish_service(runtime);
}

/// A connection drag paints its ghost and verdict through the hot layer from
/// the drag's live cursor: the key carries the drag's identity, not its
/// cursor, so the moves cost no rebuilds. Picking an edge up off its input
/// drops that wire from the cached world exactly once (at drag start) and
/// puts it back at release; releasing on the same input leaves the edge
/// untouched.
#[gpui_kit::test]
fn connection_drag_frames_rebuild_nothing_and_paint_through_the_hot_layer(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    let edge_before = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            edge.id(),
            edge.src(),
            edge.dst(),
            edge.dst_port(),
            graph.edges().len(),
        )
    });
    let frame = canvas_frame(&view, cx);
    let (destination_index, input_index) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let destination = graph
            .nodes()
            .iter()
            .find(|node| node.inputs().iter().any(|port| port.id() == edge_before.3))
            .unwrap();
        let input_index = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge_before.3)
            .unwrap();
        let destination_index = frame
            .world
            .nodes
            .iter()
            .position(|card| card.id == format!("{:?}", destination.id()))
            .unwrap();
        (destination_index, input_index)
    });
    let grab = frame.bounds.origin
        + point(
            px(frame.nodes[destination_index].inputs[input_index].0),
            px(frame.nodes[destination_index].inputs[input_index].1),
        );
    let worlds_before_down = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    render(cx);
    // Absorb the retained-frame bookkeeping the drag-start render can spend
    // one frame later, so the measured window starts settled.
    for _ in 0..3 {
        cached_frame(cx);
    }
    let baseline_rebuilds = controls_rebuilds(&view, cx);
    let baseline_paints = gesture_paints(&view, cx);
    let baseline_worlds = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    // The picked-up edge is out of the cached world already.
    assert_eq!(
        baseline_worlds,
        worlds_before_down + 1,
        "the detached drag must re-project the world exactly once at start"
    );
    // The shared frame is the one the cached canvas painted: it must carry
    // the world with the picked-up wire dropped.
    let shared_wires = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .canvas_frame
            .read()
            .map(|frame| frame.world.wires.len())
    });
    assert_eq!(
        shared_wires,
        Some(edge_before.4 - 1),
        "the picked-up edge must not paint from the cached canvas"
    );
    for step in 1..=5u32 {
        cx.simulate_mouse_move(
            point(
                px(f32::from(grab.x) + step as f32 * 24.),
                px(f32::from(grab.y) - step as f32 * 18.),
            ),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cached_frame(cx);
    }
    let mid_rebuilds = controls_rebuilds(&view, cx);
    let mid_paints = gesture_paints(&view, cx);
    let mid_worlds = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    assert_eq!(
        mid_rebuilds, baseline_rebuilds,
        "connection drag frames must not rebuild the cached page"
    );
    assert!(
        mid_paints >= baseline_paints + 5,
        "the ghost must paint per connection drag frame"
    );
    assert_eq!(
        mid_worlds, baseline_worlds,
        "the world stays cached while only the cursor moves"
    );
    cx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::default());
    cached_frame(cx);
    view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(
            graph.edges().len(),
            edge_before.4,
            "releasing on the detached input keeps the edge"
        );
        assert!(
            graph
                .edges()
                .iter()
                .any(|edge| edge.src() == edge_before.1 && edge.dst() == edge_before.2),
            "the picked-up edge survives the drag"
        );
        assert_eq!(
            shell.graph_view.world_builds,
            baseline_worlds + 1,
            "release puts the wire back with one re-projection"
        );
    });
    finish_service(runtime);
}

/// Pan frames change only the camera: the page key changes (the cached
/// canvas must repaint at the shifted camera) but the world — the expensive
/// projection — must come back from the cache until something it contains
/// actually moves.
#[gpui_kit::test]
fn pan_frames_reuse_the_cached_world(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (shell.graph_view.world_builds, trace.graph_renders)
    });
    for step in 1..=5u32 {
        view.update(cx, |shell, cx| {
            shell
                .graph_view
                .camera
                .pan_by(step as f32 * 12., step as f32 * 7.);
            cx.notify();
        });
        cached_frame(cx);
    }
    view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        assert_eq!(
            shell.graph_view.world_builds, baseline.0,
            "pan frames must not re-project the world"
        );
        assert!(
            trace.graph_renders > baseline.1,
            "the cached canvas still repaints at the shifted camera"
        );
    });
    // Something the world contains moved: the cache must give way.
    let node = view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (999., 999.));
        cx.notify();
    });
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.world_builds,
            baseline.0 + 1,
            "a position change must re-project the world"
        );
    });
    finish_service(runtime);
}

/// The canvas painters' text shaping cache absorbs a full repaint: a
/// rebuild re-paints every visible card's labels at the same zoom, and none
/// of them may run the shaper again (audit A-1 — the same lines used to
/// re-shape, overflowing titles re-running the truncation binary search, on
/// every display frame).
#[gpui_kit::test]
fn canvas_repaints_reuse_their_shaped_text(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = census_shapes(&view, cx);
    assert!(baseline > 0, "the first paint shaped the cards' labels");
    // A selection change forces a genuine rebuild: the cached canvas
    // re-paints every visible card at the same zoom.
    let node = view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    view.update(cx, |shell, cx| {
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        census_shapes(&view, cx),
        baseline,
        "a repaint at the same zoom must shape nothing new"
    );
    finish_service(runtime);
}

/// A zoom change re-projects every label at a new font size, so the repaint
/// must run the shaper again: the cache keys by style, and a hit here would
/// paint the previous zoom's glyphs inside the new bounds — every card's
/// text at the stale scale while its geometry scales correctly.
#[gpui_kit::test]
fn canvas_zoom_repaints_shape_their_labels_again(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = census_shapes(&view, cx);
    assert!(baseline > 0, "the first paint shaped the cards' labels");
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.zoom = 1.5;
        shell.graph_view.camera.adjusted = true;
        cx.notify();
    });
    cached_frame(cx);
    assert!(
        census_shapes(&view, cx) > baseline,
        "a zoom change must re-shape the labels at the new size"
    );
    // And the cache still absorbs an unchanged repaint at the new zoom.
    let zoomed = census_shapes(&view, cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        census_shapes(&view, cx),
        zoomed,
        "an unchanged repaint at the new zoom must shape nothing new"
    );
    finish_service(runtime);
}

/// Use the real pinch handler and painter, but no Windows input driver or
/// audio hardware: nearby camera scales must not each shape a new text set.
#[gpui_kit::test]
fn continuous_pinch_does_not_shape_a_new_text_set_per_frame(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            zoom: 1.,
            adjusted: true,
            ..shell.graph_view.camera
        };
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    cached_frame(cx);
    let frame = canvas_frame(&view, cx);
    let position = frame.bounds.origin + point(px(600.), px(600.));
    assert!(frame.bounds.contains(&position));
    let before = census_shapes(&view, cx);
    assert!(before > 0, "visible labels exercise the shaper");

    for _ in 0..64 {
        cx.simulate_event(PinchEvent {
            position,
            delta: 0.0001,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        });
        cached_frame(cx);
    }

    let zoom = canvas_frame(&view, cx).camera.zoom;
    let new_shapes = census_shapes(&view, cx) - before;
    finish_service(runtime);
    let expected = crate::ui::scroll_policy::pinch_zoom_factor(0.0001).powi(64);
    assert!((zoom - expected).abs() < 0.0002, "{zoom} != {expected}");
    assert!(
        new_shapes <= before * 2,
        "nearby scales shaped {new_shapes} new lines; initial paint shaped {before}"
    );
}

/// A real pinch sweep crosses enough different sizes that quarter-pixel
/// keys alone cannot keep a single gesture's text cache population small.
#[gpui_kit::test]
fn wide_pinch_reuses_text_until_the_gesture_settles(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            zoom: 1.,
            adjusted: true,
            ..shell.graph_view.camera
        };
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    cached_frame(cx);
    let frame = canvas_frame(&view, cx);
    let anchor = (600., 600.);
    let world_anchor = frame.camera.canvas_to_world(anchor);
    let position = frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    assert!(frame.bounds.contains(&position));
    let before = census_shapes(&view, cx);
    let raster_before = cx.update(|window, _| window.canvas_glyph_count());
    assert!(before > 0 && raster_before > 0);

    for step in 0..64 {
        let phase = if step == 0 {
            TouchPhase::Started
        } else {
            TouchPhase::Moved
        };
        cx.simulate_event(PinchEvent {
            position,
            delta: 0.006,
            modifiers: Modifiers::default(),
            phase,
        });
        cached_frame(cx);
        if step == 31 {
            // A held gesture can pause without ending. Only the real end
            // should allocate the final-size glyphs.
            cx.executor().advance_clock(Duration::from_millis(200));
            cached_frame(cx);
            assert_eq!(
                view.read_with(cx, |shell, _| shell.graph_view.shapes.borrow().preview_zoom),
                Some(1.)
            );
        }
    }

    let added = census_shapes(&view, cx) - before;
    let raster_added = cx
        .update(|window, _| window.canvas_glyph_count())
        .saturating_sub(raster_before);
    let moved = canvas_frame(&view, cx).camera;
    let projected_anchor = moved.world_to_canvas(world_anchor);
    assert_close(projected_anchor.0, anchor.0);
    assert_close(projected_anchor.1, anchor.1);
    let outside_canvas = point(frame.bounds.left() - px(10.), frame.bounds.top() - px(10.));
    cx.simulate_event(PinchEvent {
        position: outside_canvas,
        delta: 0.,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Ended,
    });
    cached_frame(cx);
    let settled = canvas_frame(&view, cx).camera;
    let settled_zoom = settled.zoom;
    let total = census_shapes(&view, cx) - before;
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.shapes.borrow().preview_zoom.is_none());
        assert!(!shell.graph_view.text_pinch_active);
    });

    // Wheels don't send a pinch end. They still settle after a quiet period.
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.shapes.borrow().preview_zoom,
            Some(settled_zoom)
        );
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.shapes.borrow().preview_zoom.is_none());
    });
    finish_service(runtime);
    assert!(
        moved.zoom > 1.4,
        "the geometry zoom must continue during the pinch"
    );
    assert_eq!(moved, settled, "settling text must not move the camera");
    assert!(
        added <= before * 2,
        "gesture produced {added} new shapes; initial paint produced {before}"
    );
    assert!(
        total > added,
        "settled text must be reshaped at the final scale"
    );
    eprintln!(
        "wide pinch: {added} extra shaping calls, {raster_added} new glyph raster keys, {total} shaping calls including settle"
    );
    assert!(
        raster_added <= 64,
        "gesture inserted {raster_added} glyph raster keys"
    );
}

/// Settled zooms, unlike intermediate frames, still need crisp glyphs at
/// their own size. Repeated stops must not retain all those old variants.
#[gpui_kit::test]
fn settled_zoom_does_not_retain_every_raster_size(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    let initial_global = cx.update(|window, _| {
        window.set_canvas_glyph_test_limit(64);
        window.text_system().raster_bounds_count()
    });
    let mut max_entries = 0;
    let mut last_entries = 0;
    for step in 0..120 {
        view.update(cx, |shell, cx| {
            shell.graph_view.camera = Camera {
                zoom: 0.8 + (step % 60) as f32 * 0.02,
                adjusted: true,
                ..shell.graph_view.camera
            };
            cx.notify();
        });
        cached_frame(cx);
        last_entries = cx.update(|window, _| {
            assert!(
                window.canvas_glyphs_are_present(),
                "a retained tile was evicted"
            );
            window.canvas_glyph_count()
        });
        max_entries = max_entries.max(last_entries);
    }
    // Replay the final frame without invalidating its cached view.
    cached_frame(cx);
    cx.update(|window, _| {
        assert!(window.canvas_glyphs_are_present());
        assert_eq!(window.canvas_glyph_count(), last_entries);
        assert_eq!(window.text_system().raster_bounds_count(), initial_global);
    });
    finish_service(runtime);
    eprintln!("120 settled paints: at most {max_entries} window-local keys; {last_entries} at end");
    assert!(
        max_entries <= 64,
        "settled sizes retained {max_entries} glyph raster keys"
    );
}

pub(super) fn controls_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.graph_view.controls.read(cx).rebuild_count()
    })
}

/// Delivers a snapshot the way the service does — a fresh Arc behind a shell
/// notification — without a full-window refresh, which rebuilds every panel
/// regardless of the caches. The graph Arc is shared with the clone, so the
/// caller's change is the only `ControlsKey` input that moves. The seeded
/// service thread stays parked and nothing on this path polls it, so no
/// later publish overwrites what was delivered here.
pub(super) fn publish_snapshot(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut crate::service::AppSnapshot),
) {
    view.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        change(&mut snapshot);
        shell
            .state
            .update(cx, |state, _| state.snapshot = Arc::new(snapshot));
        cx.notify();
    });
    cached_frame(cx);
}

/// The canvas world reads the node catalog for the cards' binding chips, so
/// a catalog-only republish (a device refresh with the graph untouched) must
/// rebuild the cached page on that notification alone — the value-equal graph
/// must not hold it back — and later key-neutral notifications must replay
/// the fresh paint.
#[gpui_kit::test]
fn graph_panel_rebuilds_on_a_catalog_only_republish(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::DeviceRow;
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    // Absorb the first-notification rebuild the retained-frame bookkeeping
    // can spend after a full-window refresh, then read the settled baseline.
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let before = controls_rebuilds(&view, cx);

    publish_snapshot(&view, cx, |snapshot| {
        std::sync::Arc::make_mut(&mut snapshot.catalog)
            .outputs
            .push(DeviceRow {
                endpoint_id: "probe-speakers".into(),
                name: "Probe speakers".into(),
            });
    });
    assert_eq!(
        controls_rebuilds(&view, cx),
        before + 1,
        "a catalog-only publish must rebuild the graph page exactly once"
    );
    assert!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .catalog
            .outputs
            .iter()
            .any(|row| row.endpoint_id == "probe-speakers")),
        "the probe row must be in the published catalog"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        controls_rebuilds(&view, cx),
        before + 1,
        "a notification without a publish must replay the cached page"
    );
    finish_service(runtime);
}

/// How many times the canvas world was actually re-projected. Separate from
/// the page's rebuild count: a camera change rebuilds the page over the same
/// world.
pub(super) fn world_projections(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.graph_view.world_builds)
}

/// The canvas world names a plugin's extra inputs by the library it was
/// projected against (`ui::ports::input_mark` reads the assigned plugin's
/// bus roles), so a library-only swap — a rescan that changed a descriptor
/// while the graph, its Arc included, stayed untouched — must rebuild the
/// page and re-project the world on that notification alone. Keyed without
/// the library, the canvas kept the old `SC` / `AUX` terms for as long as
/// the graph compared equal, while the matrix, the inspector and the mixer
/// read the new library on their own every render.
#[gpui_kit::test]
fn graph_panel_reprojects_the_world_on_a_library_only_swap(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::test_support::{plugin_with_roles, role_library};
    use crate::ui::ports::InputMark;
    use moiren_plugins::spec::PluginBusRole;

    let (context, plugin) = plugin_with_roles(&[PluginBusRole::Sidechain]);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let graph_before = view.read_with(cx, |shell, cx| {
        Arc::clone(&shell.state.read(cx).snapshot.graph)
    });
    let before = (controls_rebuilds(&view, cx), world_projections(&view, cx));

    // Before the swap the cached world names the declared sidechain bus `SC`.
    let world_before = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .world_cache
            .as_ref()
            .expect("the graph page holds a cached world")
            .world
            .clone()
    });
    let card_before = world_before
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .expect("the plugin card is in the cached world");
    assert_eq!(
        card_before.input_ports[1].mark,
        InputMark::Sidechain,
        "the declared sidechain bus reads SC against the seeded library"
    );
    assert_eq!(card_before.input_ports[1].hint_text(), "SC");
    let sidechain_port = card_before.input_ports[1].id;

    let swapped = Arc::new(role_library(&[PluginBusRole::Aux]).0);
    publish_snapshot(&view, cx, |snapshot| {
        snapshot.plugins = Arc::clone(&swapped);
    });
    assert!(
        view.read_with(cx, |shell, cx| {
            let snapshot = &shell.state.read(cx).snapshot;
            Arc::ptr_eq(&snapshot.graph, &graph_before) && Arc::ptr_eq(&snapshot.plugins, &swapped)
        }),
        "the publish must swap the library alone: a fresh plugins Arc behind the same graph Arc"
    );
    assert_eq!(
        controls_rebuilds(&view, cx),
        before.0 + 1,
        "a library-only publish must rebuild the graph page exactly once"
    );
    assert_eq!(
        world_projections(&view, cx),
        before.1 + 1,
        "a library-only publish must re-project the canvas world exactly once"
    );

    // The re-projected world reads the same port — matched by port id, not
    // by position — against the new library: the bus is now reported `Aux`.
    let world_after = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .world_cache
            .as_ref()
            .expect("the re-projected world is cached")
            .world
            .clone()
    });
    let card_after = world_after
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .expect("the plugin card is in the re-projected world");
    let port_after = card_after
        .input_ports
        .iter()
        .find(|port| port.id == sidechain_port)
        .expect("the same input port id survives the library-only swap");
    assert_eq!(
        port_after.mark,
        InputMark::Aux,
        "port {sidechain_port:?} (matched by id) reads the swapped library's Aux role"
    );
    assert_eq!(
        port_after.hint_text(),
        "AUX",
        "port {sidechain_port:?} (matched by id) presents the AUX term"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        controls_rebuilds(&view, cx),
        before.0 + 1,
        "a notification without a publish must replay the cached page"
    );
    assert_eq!(
        world_projections(&view, cx),
        before.1 + 1,
        "a replay must reuse the world projected against the new library"
    );
    finish_service(runtime);
}
