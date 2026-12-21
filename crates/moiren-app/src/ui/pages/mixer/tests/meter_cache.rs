// Mixer tests: meter animation, probe cadence, strip caches, and live readouts.
use super::support::*;
use super::*;

#[gpui_kit::test]
fn mixer_meter_animation_does_not_rebuild_strips(cx: &mut TestAppContext) {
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
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| {
        assert!(
            !window.is_a11y_active(),
            "this regression measures the accessibility-inactive cache path"
        );
        window.render_frame(cx);
    });
    // Live publications must arm the animation loop before the steady-state
    // strip measurements begin.
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    // The inspector's closing spring is a real layout change, not a meter
    // invalidation. Let it finish before measuring steady-state frames.
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let before = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (trace.strip_renders, trace.meter_paints)
    });
    cx.update(|window, _| {
        let toolbar = window.find("app-toolbar").bounds();
        let status = window.find("engine-statusbar").bounds();
        assert_eq!(toolbar.size.width, px(1440.));
        assert_eq!(status.size.width, toolbar.size.width);
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    let after = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        assert!(
            shell.metering.node_meter_points.borrow().contains(&node),
            "cached meter demand must survive"
        );
        (trace.strip_renders, trace.meter_paints)
    });
    assert_eq!(
        after.0, before.0,
        "meter animation should only redraw meters"
    );
    assert!(
        after.1 >= before.1 + 10,
        "the meter canvas must actually paint"
    );
    // The toolbar and status bar rebuild every frame by necessity: their
    // window drag regions must re-register their hitboxes per frame (the
    // splice does not replay window-control registrations). The cached
    // invariants that matter are the strips and their meters.

    // Service elapsed-time publications notify the shell, not Mixer controls.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            std::sync::Arc::make_mut(&mut state.snapshot).elapsed += Duration::from_secs(1);
        });
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders),
        after.0,
        "control polling must not invalidate unchanged strips"
    );

    // A real control edit invalidates the cache without a forced refresh.
    // (Selection styles the live column since the routing split, so the
    // cached body's edit flag steps in as the trigger instead.)
    view.update(cx, |shell, cx| {
        shell.mixer.presentation.editing_value = Some(node);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders) > after.0);

    let controls_before = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    let fader = view.read_with(cx, |shell, _| {
        shell.mixer.presentation.faders[&node].state.clone()
    });
    cx.update(|window, cx| fader.update(cx, |slider, cx| slider.set_value(0.25, window, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders) > controls_before,
        "slider state notifications must invalidate cached thumb geometry"
    );

    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Settings {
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
            "settings must stop the meter frame loop"
        );
    });
    finish_service(runtime);
}

/// Silence parks every observed layer at the scale bottom, so the vsync loop
/// must stand down instead of redrawing idle meters; fresh data re-arms it
/// through the control-side pump exactly as the desktop poll would.
#[gpui_kit::test]
fn mixer_meter_silence_stands_down_the_frame_loop_until_data_returns(cx: &mut TestAppContext) {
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
    // Live full-scale audio keeps the loop armed.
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
    // Digital silence (no publications) parks every layer at the scale
    // bottom; the loop must stop requesting frames entirely.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            let frames = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            frames == 0
        })
    });
    // Fresh data re-arms the loop: the control-side pump notices the raw
    // change, notifies, and the canvas requests frames again.
    backend_state.pause_audio.store(false, Ordering::SeqCst);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            if shell.pump_meters(cx) {
                cx.notify();
            }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx) > 0
        })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_phase_only_start_restores_legacy_meter_probes(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        shell.state.update(cx, |state, _| {
            let snapshot = std::sync::Arc::make_mut(&mut state.snapshot);
            snapshot.desired = Some(crate::service::SessionSpec {
                source: crate::service::InputSelection::Tone { frequency_hz: 440. },
                output_endpoint_id: "output".into(),
                gain: 1.,
                pan: 0.,
                max_block_frames: 256,
            });
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            for entry in &mut graph.nodes {
                if graph.graph.get_node(entry.id).unwrap().kind() == NodeKind::Source {
                    entry.source = snapshot.desired.as_ref().map(|spec| spec.source.clone());
                }
                if graph.graph.get_node(entry.id).unwrap().kind() == NodeKind::Sink {
                    entry.output_endpoint_id = Some("output".into());
                }
            }
        });
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    assert_eq!(
        view.read_with(cx, |shell, _| shell.metering.meter_points.get()),
        (false, false)
    );
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            std::sync::Arc::make_mut(&mut state.snapshot).phase =
                crate::service::SessionPhase::Running
        });
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        view.read_with(cx, |shell, _| shell.metering.meter_points.get()),
        (true, true)
    );
    finish_service(runtime);
}

/// Issue #83 (audit HC-5, precondition S-6): the legacy probe flags are a
/// shared `(bool, bool)` slot, and the issue feared a last-writer-wins
/// clash between two strips bound to the same device. The service accepts
/// the duplicate binding into the candidate and rejects it only at apply
/// time — the fault lands on the sibling strip while the session keeps
/// running — and the probe mount is keyed by the observed node's identity
/// (`meter_probe_eligible`), so only the primary strip owns a
/// flag. Scrolling the sibling completely off-viewport must leave the
/// visible primary's flag set; scrolling the primary off must release it.
#[gpui_kit::test]
fn mixer_probe_flag_survives_a_same_device_sibling_offscreen(cx: &mut TestAppContext) {
    use crate::service::{
        AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase,
        SessionSpec,
    };
    let backend = crate::service::test_backend::FakeBackend::default();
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
    let primary = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source)
        .unwrap()
        .id();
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
    settle_panels(cx);

    // The issue's S-6 precondition, forced through the real service: the
    // second Source bound to the same endpoint stays in the candidate
    // (both strips render) while the apply fails on it — a node-aimed
    // fault on the sibling, session still running.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Source,
                channels: 2,
            }))
        })
    });
    let sibling = crate::ui::shell::test_harness::wait_for(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .filter(|node| node.kind() == NodeKind::Source)
                .map(|node| node.id())
                .find(|id| *id != primary)
        })
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::BindSource {
                node: sibling,
                source: InputSelection::Physical {
                    endpoint_id: "input".into(),
                },
            }))
        })
    });
    crate::ui::shell::test_harness::wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot.phase == SessionPhase::Running && snapshot.graph.node_faulted(sibling)
        })
    });

    // Overflow the channel row and trail the sibling strip at its far
    // end, beyond the right edge and after the primary in strip order: a
    // probe mounted there (the regression this pins) would prepaint last
    // and overwrite the shared flag with false while the primary is still
    // on screen — exactly the issue's last-writer-wins failure.
    for _ in 0..6 {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: NodeKind::Gain,
                    channels: 2,
                }))
            })
        });
    }
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let order = &mut shell.mixer.presentation.order;
        order.retain(|id| *id != sibling);
        order.push(sibling);
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.mixer.presentation.order.last(),
            Some(&sibling),
            "the sibling strip must trail the channel row"
        );
        assert!(
            shell.metering.node_meter_points.borrow().contains(&primary),
            "the primary strip must be on screen and demanded"
        );
        assert_eq!(
            shell.metering.meter_points.get(),
            (true, true),
            "a same-device sibling strip beyond the viewport must not clear \
             the visible strip's probe flag (issue #83)"
        );
    });

    // Negative control: the primary's own probe releases once the primary
    // itself scrolls off the left edge.
    view.update(cx, |shell, cx| {
        shell.mixer.scroll.set_offset(point(px(-160.), px(0.)));
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.metering.meter_points.get().0,
            "scrolling the primary strip off-viewport must release its own probe flag"
        );
    });
    finish_service(runtime);
}

/// The per-strip split (design 17): a publish that changes one strip's
/// content rebuilds exactly that strip's panel — its siblings compare their
/// keys equal and replay their cached paint. Under the whole-page panel this
/// same edit paid one full strip-tree render per publish.
#[gpui_kit::test]
fn mixer_publish_rebuilds_only_the_changed_strip(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // The inspector's closing spring notifies its way through the first
    // second; let it finish or every frame rebuilds every panel.
    crate::ui::shell::test_harness::settle_panels(cx);
    let target = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let muted = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(target)
                .is_some_and(|node| node.mixer.muted)
        })
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.edit_mixer(target, |state| state.muted = !state.muted)
        });
    });
    // Land the publish without rendering: `render_frame` refreshes the whole
    // window and would rebuild every panel regardless of the caches.
    wait_until(Duration::from_secs(2), || muted(&view, cx));
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    cx.update(|window, cx| {
        assert!(!window.is_a11y_active(), "measuring the cached path");
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    assert_eq!(
        after - before,
        1,
        "only the edited strip's panel may rebuild; siblings must replay"
    );
    finish_service(runtime);
}

/// The capture-tap monitor meters must not keep the frame loop armed for a
/// display the node level topics already cover. The Graph page mounts no
/// legacy probes and stands down at silence; the Mixer page's pre-fader tap
/// keeps producing signal even when the fader is muted, so a live tap
/// subscription pinned the whole page to display-rate frames and burned a
/// core.
#[gpui_kit::test]
fn mixer_stands_down_while_the_capture_tap_still_has_signal(cx: &mut TestAppContext) {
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
    let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| crate::ui::state::UiState::new(handle, snapshot));
    let (view, cx) = crate::ui::shell::test_harness::shell_with_state(cx, state);
    cx.simulate_resize(size(px(1024.), px(720.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    view.update(cx, |shell, cx| {
        assert!(
            shell.metering.meter_points.get().0,
            "the source strip's capture probe must be mounted on the page"
        );
        assert!(
            shell
                .state
                .read(cx)
                .snapshot
                .signal_topics
                .node_levels
                .contains_key(&node),
            "the source node's level topic must cover its meter"
        );
    });
    // Park the session at digital silence (the fake engine ignores mixer
    // mutes, so the silence fixture pauses its render loop instead). The
    // probe stays mounted and the node stays managed: the legacy capture
    // tap must not be subscribed, and its motion must not hold the frame
    // arbiter open for a display the node topic already covers.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    // The ballistics need a few seconds to fall from full scale to rest.
    crate::ui::shell::test_harness::wait_until(Duration::from_secs(8), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.at_rest() && !shell.frames_wanted(cx)
        })
    });
    view.read_with(cx, |shell, cx| {
        assert!(
            shell.metering.meter_points.get().0,
            "the probe must stay mounted while the page is at rest"
        );
        assert!(
            !shell.metering.meters.input_subscribed(),
            "the capture tap stayed subscribed for a display the node topic covers"
        );
        assert!(
            !shell.frames_wanted(cx),
            "the frame loop must stand down once every displayed meter is at rest"
        );
    });
    finish_service(runtime);
}

/// Exercise a real managed publisher: painting cannot pass just by reusing
/// frozen levels or silently dropping visibility/subscription demand.
#[gpui_kit::test]
fn mixer_cached_controls_keep_live_levels_clip_reset_and_scroll_geometry(cx: &mut TestAppContext) {
    use crate::service::{
        AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase,
        SessionSpec,
    };
    use std::sync::{Arc, atomic::Ordering};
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
    let levels = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .node_meters
            .raw_levels(node)
            .unwrap()
            .to_vec()
    });
    assert!(
        levels[0].peak >= 1.,
        "the fake physical source is full scale"
    );
    assert!(view.read_with(cx, |shell, cx| {
        shell.state.read(cx).node_meters.channel_clips(node)[0]
    }));
    crate::ui::shell::test_harness::settle_panels(cx);
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    // Drain any already-published windows before resetting the clip latch.
    std::thread::sleep(Duration::from_millis(20));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let (bar_before, strips_before, paints_before) = view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        (
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            trace.strip_renders,
            trace.meter_paints,
        )
    });
    std::thread::sleep(Duration::from_millis(30));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        assert_eq!(
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            bar_before,
            "a publisher stall must hold the bar instead of reading as a dip"
        );
        assert_eq!(trace.strip_renders, strips_before);
        assert!(
            trace.meter_paints > paints_before,
            "cached controls must not freeze the meter pump"
        );
    });
    cx.update(|window, cx| window.click(SharedString::from(format!("meter-reset-{node:?}")), cx));
    assert!(view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .node_meters
            .channel_clips(node)
            .is_empty()
    }));

    // Add enough strips to overflow. Both the cache and overlay geometry must
    // follow an ordinary notified edit; no test-only forced refresh here.
    for _ in 0..5 {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: NodeKind::Gain,
                    channels: 2,
                }))
            })
        });
        poll(&view, cx);
    }
    let before = view.read_with(cx, |shell, _| {
        shell
            .mixer
            .geometry
            .read()
            .unwrap()
            .track_bounds(node)
            .unwrap()
    });
    view.update(cx, |shell, cx| {
        shell.mixer.scroll.set_offset(point(px(-160.), px(0.)));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let after = view.read_with(cx, |shell, _| {
        shell
            .mixer
            .geometry
            .read()
            .unwrap()
            .track_bounds(node)
            .unwrap()
    });
    assert_eq!(after.left(), before.left() - px(160.));
    assert!(
        !view.read_with(cx, |shell, _| shell
            .metering
            .node_meter_points
            .borrow()
            .contains(&node)),
        "offscreen strips must not remain demanded"
    );
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            Arc::make_mut(&mut state.snapshot).phase = SessionPhase::Idle
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    assert!(view.read_with(cx, |shell, cx| {
        shell.state.read(cx).node_meters.raw_levels(node).is_none()
    }));
    finish_service(runtime);
}

/// The strip readout must speak the inspector's marker semantics (audit
/// SD-6): a full-scale transient followed by silence walks the number back
/// down with the decaying marker instead of staying pinned at the retained
/// raw peak's all-time maximum, and the text is spelled by the same
/// `dbfs_text` the inspector's "Peak" row uses. The readout's shaping is
/// shared across strips and keyed by text: held frames re-shape nothing,
/// every distinct dB string shapes exactly once, and no per-node cache
/// entry exists to outlive a deleted node (audit HC-7).
#[gpui_kit::test]
fn mixer_strip_readouts_follow_the_marker_and_share_one_shape_per_text(cx: &mut TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use crate::ui::presentation::dbfs_text;
    use std::sync::atomic::Ordering;
    let full_scale = dbfs_text(1.);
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
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // The fake physical source runs full scale, so every visible strip's
    // readout holds the same "+0.0 dBFS" text. Warm up until every demanded
    // node is observed and painted at that held value.
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            let surface = shell.mixer.frame.read(cx).surface();
            let surface = surface.borrow();
            shell.metering.node_meter_points.borrow().iter().all(|&id| {
                shell
                    .state
                    .read(cx)
                    .node_meters
                    .channel_levels(id)
                    .is_some()
                    && surface
                        .last_readout(id)
                        .is_some_and(|text| text == full_scale)
            }) && surface
                .last_readout(node)
                .is_some_and(|text| text == full_scale)
        })
    });
    let (shapes_held, entries_held, paints_held) = view.read_with(cx, |shell, cx| {
        let surface = shell.mixer.frame.read(cx).surface();
        let (shapes, entries) = surface.borrow().readout_shape_stats();
        (shapes, entries, shell.trace.borrow().meter_paints)
    });
    assert_eq!(entries_held, shapes_held, "one entry per distinct text");
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let surface = shell.mixer.frame.read(cx).surface();
        let (shapes, entries) = surface.borrow().readout_shape_stats();
        assert_eq!(
            shapes, shapes_held,
            "every strip holds the same text: held frames must replay the shaped line"
        );
        assert_eq!(
            entries, shapes,
            "each shaper run inserted exactly one distinct text"
        );
        assert!(
            shell.trace.borrow().meter_paints > paints_held,
            "held frames actually painted readouts"
        );
    });

    // Silence the fader: publications continue (silent windows), the bar
    // falls immediately, the marker holds its half second and then falls at
    // the default Fast rate (40 dB/s). The readout must follow it down
    // instead of staying latched at the transient's maximum.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.edit_mixer(node, |state| state.muted = true)
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .is_some_and(|node| node.mixer.muted)
        })
    });
    // Keep pumping across the hold and into the fall: a single frame after a
    // long sleep would drain a backlog of stale pre-mute windows from the
    // bounded queue and re-anchor the marker, instead of observing the decay
    // the display sees at real frame rates.
    let decay = std::time::Instant::now() + Duration::from_millis(1000);
    while std::time::Instant::now() < decay {
        std::thread::sleep(Duration::from_millis(30));
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let (shapes_fallen, readout, inspector) = view.read_with(cx, |shell, cx| {
        let surface = shell.mixer.frame.read(cx).surface();
        let surface = surface.borrow();
        let (shapes, entries) = surface.readout_shape_stats();
        assert_eq!(
            entries, shapes,
            "the shared cache still holds one entry per text"
        );
        let marker = shell
            .state
            .read(cx)
            .node_meters
            .channel_levels(node)
            .unwrap()[0]
            .marker;
        (
            shapes,
            surface.last_readout(node).unwrap(),
            dbfs_text(marker),
        )
    });
    assert!(
        shapes_fallen > shapes_held,
        "the falling marker must re-shape: the old raw-peak readout never changed again"
    );
    assert_eq!(
        readout, inspector,
        "the strip readout equals the inspector's Peak spelling at the same instant"
    );
    assert_ne!(
        readout, full_scale,
        "the transient's maximum is no longer pinned"
    );
    finish_service(runtime);
}

/// The hot layer repaints every strip's channel labels ("L"/"R") every
/// display frame, but the label texts are static: the shared (text, size)
/// shaping cache must shape each distinct label exactly once and replay it
/// while the meter frames keep painting (audit A-2, the last HC-8 residual).
#[gpui_kit::test]
fn mixer_channel_labels_share_one_shape_per_text_across_meter_frames(cx: &mut TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::collections::BTreeSet;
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
    // The fixed session is the stereo chain, so every strip spells "L"/"R".
    assert!(
        snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .all(|node| node.channels() == 2),
        "the fixed test session must stay stereo for the label set below"
    );
    let expected: BTreeSet<String> = ["L", "R"].into_iter().map(String::from).collect();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| crate::ui::state::UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // Warm up until every demanded node is observed and the labels have
    // flowed through the cache.
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            let surface = shell.mixer.frame.read(cx).surface();
            let surface = surface.borrow();
            shell.metering.node_meter_points.borrow().iter().all(|&id| {
                shell
                    .state
                    .read(cx)
                    .node_meters
                    .channel_levels(id)
                    .is_some()
            }) && surface.painted_labels() == expected
        })
    });
    let (shapes_held, paints_held) = view.read_with(cx, |shell, cx| {
        let surface = shell.mixer.frame.read(cx).surface();
        let (shapes, entries) = surface.borrow().label_shape_stats();
        assert_eq!(entries, shapes, "one entry per distinct label");
        (shapes, shell.trace.borrow().meter_paints)
    });
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let surface = shell.mixer.frame.read(cx).surface();
        let surface = surface.borrow();
        let (shapes, entries) = surface.label_shape_stats();
        assert_eq!(
            shapes, shapes_held,
            "held frames must replay the shaped labels instead of reshaping"
        );
        assert_eq!(
            entries, shapes,
            "each shaper run inserted exactly one distinct label"
        );
        assert_eq!(
            surface.painted_labels(),
            expected,
            "the labels kept painting through the cache"
        );
        assert!(
            shell.trace.borrow().meter_paints > paints_held,
            "held frames actually painted the meter layer"
        );
    });
    finish_service(runtime);
}

/// == tests appended from feat/overlay-scrollbars ==
/// An edge edit must hit every strip's cache equally: the routing rows
/// moved out of the cached body, so edges render nowhere inside the cache
/// and the pruned key no longer compares the touching edges (the old key
/// rebuilt the two endpoint strips while their siblings replayed). The live
/// sections pick the new rows up on the same notification.
#[gpui_kit::test]
fn edge_edits_hit_every_strip_cache_equally_after_the_routing_split(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (source, destination) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source = graph
            .nodes()
            .iter()
            .find(|node| !node.outputs().is_empty())
            .unwrap()
            .outputs()[0]
            .id();
        let sink = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id();
        let destination = graph
            .nodes()
            .iter()
            .find(|node| !node.inputs().is_empty() && node.id() != sink)
            .unwrap()
            .inputs()[0]
            .id();
        (source, destination)
    });
    poll(&view, cx);
    // The inspector's closing spring and the sliders' first value write-backs
    // churn rebuilds for about a second after opening; let them drain so the
    // baseline counts a steady state.
    settle_panels(cx);
    poll(&view, cx);
    let before = view.read_with(cx, |shell, cx| {
        let deltas: Vec<usize> = shell
            .mixer
            .presentation
            .strips
            .values()
            .map(|host| host.read(cx).rebuild_count())
            .collect();
        (deltas, shell.trace.borrow().strip_renders)
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::Connect {
                    source,
                    destination,
                },
            ));
        });
        cx.notify();
    });
    poll(&view, cx);
    // The new send slider's first value write-back rides the same churn;
    // let it drain before counting.
    settle_panels(cx);
    poll(&view, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let after = view.read_with(cx, |shell, cx| {
        let deltas: Vec<usize> = shell
            .mixer
            .presentation
            .strips
            .values()
            .map(|host| host.read(cx).rebuild_count())
            .collect();
        (deltas, shell.trace.borrow().strip_renders)
    });
    let per_strip: Vec<usize> = after
        .0
        .iter()
        .zip(before.0.iter())
        .map(|(a, b)| a - b)
        .collect();
    assert!(
        per_strip.iter().all(|d| *d == per_strip[0]),
        "an edge edit must hit every strip's cache equally, got {per_strip:?}"
    );
    assert!(
        after.1 >= before.1,
        "the connect publish must have gone through"
    );
    // The live routing section shows the new row on the same frame.
    assert!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .edges()
            .iter()
            .any(|edge| {
                edge.src_port() == source && edge.dst_port() == destination
            })),
        "the connect must have published"
    );
    finish_service(runtime);
}

/// Lands a node-subject fault on a strip through a fresh publish: the strip
/// key projects its fault group, so exactly that strip rebuilds while its
/// siblings replay; the badge appears and clicking it opens the fault
/// popover, which a click outside dismisses; clearing the fault rebuilds
/// the strip back to rest.
#[gpui_kit::test]
fn mixer_fault_rebuilds_only_its_strip_and_the_badge_opens_the_popover(cx: &mut TestAppContext) {
    use crate::service::{GraphFault, GraphSubject};
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let target = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let badge_id = SharedString::from(format!("strip-fault-{target:?}"));

    // A publish that lands the fault, delivered the way the service does.
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            graph.faults.push(GraphFault {
                subject: GraphSubject::Node(target),
                cause: "The input source configuration is invalid".into(),
                hint: Some("Choose an input source at the top of the channel".into()),
            });
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    assert_eq!(
        after - before,
        1,
        "only the faulted strip may rebuild; siblings must replay"
    );

    // The badge opens the popover on this strip's fault group.
    cx.update(|window, cx| {
        window.click(badge_id.clone(), cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        view.read_with(cx, |shell, _| shell
            .chrome
            .fault_popover
            .is_some_and(|popover| popover.node == Some(target))),
        "the badge click must open the fault popover on its strip"
    );
    cx.update(|window, _| {
        assert!(
            window.try_find("fault-popover").is_some(),
            "popover renders"
        );
    });

    // A press outside the popover dismisses it.
    cx.update(|window, cx| {
        window.click("statusbar-format", cx);
        window.draw(cx).clear(cx);
    });
    assert!(view.read_with(cx, |shell, _| shell.chrome.fault_popover.is_none()));
    cx.update(|window, _| {
        assert!(window.try_find("fault-popover").is_none());
    });

    // Clearing the fault rebuilds the strip back to rest; the badge goes.
    // Re-baseline first: the clicks above refresh the whole window, which
    // rebuilds every panel regardless of the caches and would pollute the
    // delta.
    let before_clear = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            std::sync::Arc::make_mut(&mut snapshot.graph).faults.clear();
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let cleared = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    assert_eq!(
        cleared - before_clear,
        1,
        "clearing the fault rebuilds exactly the faulted strip"
    );
    cx.update(|window, _| {
        assert!(window.try_find(badge_id).is_none(), "the badge is gone");
    });
    finish_service(runtime);
}

/// The user's bug: clicking the meter's lit clip lamp while a full-scale
/// signal keeps publishing must put the lamp out and keep it out. A click
/// that follows another click in the same place carries the platform's
/// `click_count` 2, and that press used to be claimed by the fader beside the
/// meter — its capture-phase double-click reset acts on the window-wide
/// double-click count, so a second click anywhere in the window was consumed
/// before the meter under the pointer saw it, and the lamp never went out.
#[gpui_kit::test]
fn mixer_meter_clicks_clear_the_clip_latch_while_the_signal_keeps_clipping(
    cx: &mut TestAppContext,
) {
    let (view, cx, runtime, node) = live_mixer_with_levels(cx);
    let clips = |cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, cx| shell.state.read(cx).node_meters.clips(node))
    };
    assert!(
        clips(cx).iter().all(|clip| *clip),
        "the full-scale source must latch both channels first"
    );
    let press = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("meter-reset-{node:?}")))
            .bounds()
            .center()
    });
    cx.simulate_mouse_move(press, None, Modifiers::default());
    // The first click of a double-click pair.
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(press, MouseButton::Left, Modifiers::default());
    assert_eq!(
        clips(cx),
        [false, false],
        "the first click must clear the latch"
    );
    // A second click in the same place arrives as click_count 2: the press
    // the bug report is about. It must reach the meter and clear the latch
    // (the hold keeps it out afterwards).
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    assert_eq!(
        clips(cx),
        [false, false],
        "a repeated click must not be eaten by a double-click reset"
    );
    cx.simulate_mouse_up(press, MouseButton::Left, Modifiers::default());
    for frame in 0..3 {
        pump_frame(cx);
        assert_eq!(
            clips(cx),
            [false, false],
            "the lamp must stay out on frame {frame} of a still-overloading signal"
        );
    }
    finish_service(runtime);
}
