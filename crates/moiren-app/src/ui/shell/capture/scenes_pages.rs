//! Developer-only page capture scenes.
#[cfg(windows)]
use super::fixtures::audio_recovery_fixture;
use super::fixtures::{capture_eq, demo_spectrum_curve};
use super::probes::{Sweep, echo_probe, fader_press, status_panels, sweep_fader};
use super::*;

/// `MOIREN_CAPTURE_VIRTUAL_INPUTS`: the Graph page with the virtual-input
/// fixture at both review sizes.
#[cfg(windows)]
pub(super) async fn virtual_inputs_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    await_catalog(shell, failed, cx).await;
    shell.update(cx, |shell, cx| {
        shell.chrome.inspector_open = false;
        shell.chrome.sidebar_open = false;
        shell.set_page(Page::Graph, cx);
    });
    for (name, width, height) in [("comfortable", 1440., 900.), ("compact", 1024., 720.)] {
        let viewport = size(px(width), px(height));
        let _ = window.update(cx, |_, window, _| window.resize(viewport));
        settle(window, shell, Some(viewport), failed, cx).await;
        let fixture = shell.read_with(cx, |shell, cx| {
            virtual_inputs::snapshot(shell.state.read(cx).snapshot.as_ref().clone(), true)
        });
        match fixture {
            Ok(fixture) => {
                shell.update(cx, |shell, cx| {
                    shell
                        .state
                        .update(cx, |state, _| state.snapshot = std::sync::Arc::new(fixture));
                    shell.graph_view.camera = crate::ui::pages::Camera::default();
                    cx.notify();
                });
                capture(
                    cx,
                    directory.join(format!("graph-virtual-inputs-{name}.png")),
                );
            }
            Err(error) => {
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("Capture: virtual inputs: {error:#}");
            }
        }
    }
}

/// `MOIREN_CAPTURE_GRAPH_CARDS`: every requested node kind added through the
/// production request path and shot as a graph card.
pub(super) async fn graph_card_scenes(
    session: &CaptureSession<'_>,
    cards: &str,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    let live_cards = std::env::var_os("MOIREN_CAPTURE_GRAPH_LIVE").is_some();
    use moiren_core::graph::NodeKind;

    #[cfg(windows)]
    if !live_cards {
        await_catalog(shell, failed, cx).await;
    }
    if live_cards {
        let deadline = Instant::now() + WAIT_DEADLINE;
        loop {
            let running = shell.update(cx, |shell, cx| {
                shell.state.read(cx).snapshot.phase == crate::service::SessionPhase::Running
            });
            if running {
                break;
            }
            if Instant::now() >= deadline {
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("Capture: the graph fixture did not start");
                cx.update(|cx| cx.quit());
                return;
            }
            cx.background_executor().timer(PROBE_INTERVAL).await;
        }
    }
    let zoom = std::env::var("MOIREN_CAPTURE_GRAPH_ZOOM")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|zoom| zoom.is_finite() && (0.1..=2.).contains(zoom))
        .unwrap_or(1.);
    let show_inspector = std::env::var_os("MOIREN_CAPTURE_GRAPH_INSPECTOR").is_some();
    if std::env::var_os("MOIREN_CAPTURE_GRAPH_COMPACT").is_some() {
        let viewport = size(px(1024.), px(720.));
        let _ = window.update(cx, |_, window, _| window.resize(viewport));
        // Entering compact mode collapses the inspector once. Wait
        // for that render before explicitly reopening the fixture.
        let deadline = Instant::now() + WAIT_DEADLINE;
        while !window
            .update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                fits(window.viewport_size(), viewport) && shell.read(cx).chrome.compact
            })
            .unwrap_or(false)
        {
            if Instant::now() >= deadline {
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("Capture: compact graph viewport not applied");
                break;
            }
            cx.background_executor().timer(PROBE_INTERVAL).await;
        }
    }
    for requested in cards.split(',') {
        let kind = match requested {
            "Source" => NodeKind::Source,
            "Sink" => NodeKind::Sink,
            "Gain" => NodeKind::Gain,
            "Pan" => NodeKind::Pan,
            "Delay" => NodeKind::Delay,
            "Bus" => NodeKind::Bus,
            "Compressor" => NodeKind::Compressor,
            "Gate" => NodeKind::Gate,
            "Ducker" => NodeKind::Ducker,
            "Expander" => NodeKind::Expander,
            "Limiter" => NodeKind::Limiter,
            "Eq" => NodeKind::Eq,
            "ChannelMapper" => NodeKind::ChannelMapper,
            "Recorder" => NodeKind::Recorder,
            "Meter" => NodeKind::Meter,
            "SpectrumAnalyzer" => NodeKind::SpectrumAnalyzer,
            "ChannelSplitter" => NodeKind::ChannelSplitter,
            "MediaPlaylist" => NodeKind::MediaPlaylist,
            "Plugin" => NodeKind::Plugin,
            _ => {
                eprintln!("Unknown graph card: {requested}");
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                break;
            }
        };
        if matches!(
            kind,
            NodeKind::Ducker
                | NodeKind::Expander
                | NodeKind::Eq
                | NodeKind::Compressor
                | NodeKind::Gate
                | NodeKind::Limiter
        ) && show_inspector
        {
            shell.update(cx, |shell, cx| {
                use crate::ui::inspector::InspectorSection::ChannelStrip;
                shell.inspector.update(cx, |inspector, _| {
                    if inspector.section_open(ChannelStrip) {
                        inspector.toggle_section(ChannelStrip);
                    }
                });
            });
        }
        if !live_cards {
            shell.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                        kind,
                        channels: 2,
                    }));
                });
            });
            settle(window, shell, None, failed, cx).await;
            if kind == NodeKind::Eq {
                shell.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        let Some(node) = state
                            .snapshot
                            .graph
                            .graph
                            .nodes()
                            .iter()
                            .rev()
                            .find(|node| node.kind() == kind)
                            .map(|node| node.id())
                        else {
                            return;
                        };
                        state.dispatch(AppRequest::EditGraph(
                            crate::service::GraphEdit::SetBuiltin {
                                node,
                                state: crate::service::BuiltinState::Eq(capture_eq()),
                            },
                        ));
                    })
                });
            }
            if kind == NodeKind::Bus {
                shell.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        if let Some(node) = state
                            .snapshot
                            .graph
                            .graph
                            .nodes()
                            .iter()
                            .rev()
                            .find(|node| node.kind() == kind)
                        {
                            let bus = node.id();
                            let sources: Vec<_> = state
                                .snapshot
                                .graph
                                .graph
                                .nodes()
                                .iter()
                                .filter(|node| node.id() != bus)
                                .filter_map(|node| node.outputs().first().map(|port| port.id()))
                                .take(3)
                                .collect();
                            for source in sources {
                                state.dispatch(AppRequest::EditGraph(
                                    crate::service::GraphEdit::ConnectBusInput { source, bus },
                                ));
                            }
                        }
                    })
                });
                settle(window, shell, None, failed, cx).await;
            }
        }
        shell.update(cx, |shell, cx| {
            shell.set_page(Page::Graph, cx);
            shell.chrome.sidebar_open = false;
            shell.chrome.inspector_open = false;
            shell.selection.node = None;
            shell.selection.route = None;
            shell.graph_view.camera = Camera {
                zoom,
                pan_x: 0.,
                pan_y: 0.,
                adjusted: true,
            };
            let expanded = std::env::var_os("MOIREN_CAPTURE_GRAPH_WIDE_EQ").is_some();
            if expanded {
                shell.state.update(cx, |state, _| {
                    state
                        .node_spectra
                        .set_options(crate::ui::monitoring::SpectrumViewOptions {
                            smoothing: crate::ui::monitoring::SpectrumSmoothing::Light,
                            peak_hold: crate::ui::monitoring::SpectrumPeakHold::On,
                        })
                });
            }
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            let comparison_gain = if kind == NodeKind::Bus {
                graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Gain)
                    .map(|node| node.id())
            } else {
                None
            };
            let mut found = false;
            let mut expand_eq = None;
            for node in graph.nodes().iter().rev() {
                let focused = !found && node.kind() == kind;
                found |= focused;
                if focused && show_inspector {
                    shell.selection.node = Some(node.id());
                    shell.chrome.inspector_open = true;
                    if expanded && kind == NodeKind::Eq {
                        expand_eq = Some(node.id());
                    }
                }
                let position = if focused {
                    let x = if comparison_gain.is_some() {
                        540.
                    } else {
                        160.
                    };
                    (x / zoom, 132. / zoom)
                } else if Some(node.id()) == comparison_gain {
                    (160. / zoom, 132. / zoom)
                } else {
                    (-1000. / zoom, -1000. / zoom)
                };
                shell.graph_view.node_positions.insert(node.id(), position);
            }
            if let Some(id) = expand_eq {
                shell
                    .inspector
                    .update(cx, |inspector, _| inspector.dials.eq_expanded = Some(id));
            }
            if !found {
                eprintln!("Graph card did not appear: {requested}");
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            cx.notify();
        });
        if live_cards {
            // Audio never goes idle. Require stable panel geometry as well
            // as the current observation, not identical meter pixels.
            let deadline = Instant::now() + WAIT_DEADLINE;
            let mut bounds = None;
            let mut steady_since = Instant::now();
            let quiet = std::env::var_os("MOIREN_CAPTURE_GRAPH_QUIET").is_some();
            loop {
                let confirmed = shell.update(cx, |shell, cx| {
                    let current = shell
                        .graph_view
                        .canvas_frame
                        .read()
                        .map(|frame| frame.bounds);
                    if bounds != current {
                        bounds = current;
                        steady_since = Instant::now();
                    }
                    if bounds.is_none() || steady_since.elapsed() < REST_WINDOW {
                        return false;
                    }
                    let state = shell.state.read(cx);
                    state
                        .snapshot
                        .graph
                        .graph
                        .nodes()
                        .iter()
                        .filter(|node| node.kind() == kind)
                        .any(|node| {
                            if matches!(
                                kind,
                                NodeKind::Compressor
                                    | NodeKind::Gate
                                    | NodeKind::Ducker
                                    | NodeKind::Expander
                                    | NodeKind::Limiter
                            ) {
                                state.node_reductions.point(node.id()).is_some()
                                    && state
                                        .node_reductions
                                        .reading_db(node.id())
                                        .is_some_and(|db| db > 0. || quiet)
                                    && (kind != NodeKind::Ducker
                                        || !show_inspector
                                        || state.detector_levels.amplitude(node.id()).is_some())
                            } else if kind == NodeKind::SpectrumAnalyzer
                                || (kind == NodeKind::Eq && show_inspector)
                            {
                                state.node_spectra.curve(node.id()).is_some_and(|curve| {
                                    curve
                                        .points
                                        .iter()
                                        .any(|db| *db > crate::ui::monitoring::SPECTRUM_FLOOR_DB)
                                })
                            } else {
                                state.node_meters.levels(node.id()).is_some()
                            }
                        })
                });
                if confirmed {
                    break;
                }
                if Instant::now() >= deadline {
                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("Capture: no live observation for {requested}");
                    break;
                }
                cx.background_executor().timer(PROBE_INTERVAL).await;
            }
        } else {
            settle(window, shell, None, failed, cx).await;
        }

        if live_cards && kind == NodeKind::Ducker && show_inspector {
            // Live meters never settle. Wait for the cached inspector to
            // sample after both readings arrived, not for an idle window.
            let ready = Instant::now();
            while !shell.update(cx, |shell, cx| {
                shell
                    .inspector
                    .read(cx)
                    .observation_sampled
                    .is_some_and(|(id, at)| Some(id) == shell.selection.node && at >= ready)
            }) {
                if ready.elapsed() >= WAIT_DEADLINE {
                    eprintln!("Capture: no fresh Ducker inspector sample");
                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    break;
                }
                cx.background_executor().timer(PROBE_INTERVAL).await;
            }
        }
        capture(cx, directory.join(format!("card-{requested}.png")));
    }
}

/// `MOIREN_CAPTURE_GRAPH_SIDECHAIN`: the static Compressor/Gate/Limiter
/// sidechain fixture on the Graph, Matrix and Mixer pages.
pub(super) async fn sidechain_scenes(session: &CaptureSession<'_>, mode: &str, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    let live_cards = std::env::var_os("MOIREN_CAPTURE_GRAPH_LIVE").is_some();
    use moiren_core::graph::NodeKind;

    if mode != "free" && mode != "wired" {
        eprintln!("Unknown sidechain capture mode: {mode}");
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        cx.update(|cx| cx.quit());
        return;
    }
    // A static candidate-graph scene: the dynamics nodes'
    // sidechain ports need no audio, and the live meter
    // fixture's graph is no base for it (it carries its own
    // processors, two of them under one slot below).
    if live_cards {
        eprintln!("The sidechain capture is a static scene; it takes no live fixture");
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        cx.update(|cx| cx.quit());
        return;
    }
    #[cfg(windows)]
    await_catalog(shell, failed, cx).await;
    let zoom = std::env::var("MOIREN_CAPTURE_GRAPH_ZOOM")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|zoom| zoom.is_finite() && (0.1..=2.).contains(zoom))
        .unwrap_or(1.);
    if std::env::var_os("MOIREN_CAPTURE_GRAPH_COMPACT").is_some() {
        let _ = window.update(cx, |_, window, _| window.resize(size(px(1024.), px(720.))));
    }
    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
        shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                    kind,
                    channels: 2,
                }));
            });
        });
        settle(window, shell, None, failed, cx).await;
    }
    if mode == "wired" {
        // Fan the Source's output into the Compressor's main
        // and sidechain inputs (outputs may fan out), and
        // feed the Gate's sidechain from the Compressor: its
        // Sends list is short enough to show the sidechain
        // mark, and the Gate's Inputs row then stands on a
        // sidechain edge alone. The port ids come out as
        // values first so no graph borrow crosses the
        // dispatch below.
        let ports = shell.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            let graph = &state.snapshot.graph.graph;
            let by_kind = |kind| {
                graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == kind)
                    .map(|node| node.id())
            };
            by_kind(NodeKind::Source)
                .zip(by_kind(NodeKind::Compressor))
                .zip(by_kind(NodeKind::Gate))
                .and_then(|((source, compressor), gate)| {
                    let output = |node: moiren_core::graph::NodeId| {
                        graph.get_node(node).ok().map(|node| node.outputs()[0].id())
                    };
                    let input = |node: moiren_core::graph::NodeId, index: usize| {
                        graph
                            .get_node(node)
                            .ok()
                            .map(|node| node.inputs()[index].id())
                    };
                    Some((
                        output(source)?,
                        input(compressor, 0)?,
                        input(compressor, 1)?,
                        output(compressor)?,
                        input(gate, 1)?,
                    ))
                })
        });
        match ports {
            Some((source_out, main, sidechain, compressor_out, gate_sidechain)) => {
                shell.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        for (source, destination) in [
                            (source_out, main),
                            (source_out, sidechain),
                            (compressor_out, gate_sidechain),
                        ] {
                            state.dispatch(AppRequest::EditGraph(
                                crate::service::GraphEdit::Connect {
                                    source,
                                    destination,
                                },
                            ));
                        }
                    });
                })
            }
            None => {
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("Capture: the sidechain fixture lacks its nodes");
            }
        }
        settle(window, shell, None, failed, cx).await;
    }
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.selection.node = None;
        shell.selection.route = None;
        shell.graph_view.camera = Camera {
            zoom,
            pan_x: 0.,
            pan_y: 0.,
            adjusted: true,
        };
        // The default session's row with the dynamics row
        // below it; strays park off-canvas.
        let slots = [
            (NodeKind::Source, 150., 110.),
            (NodeKind::Gain, 470., 110.),
            (NodeKind::Pan, 790., 110.),
            (NodeKind::Sink, 1110., 110.),
            (NodeKind::Compressor, 150., 390.),
            (NodeKind::Gate, 470., 390.),
            (NodeKind::Limiter, 790., 390.),
        ];
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        for node in graph.nodes().iter() {
            let position = slots
                .iter()
                .find(|&(kind, ..)| *kind == node.kind())
                .map_or((-1000. / zoom, -1000. / zoom), |&(_, x, y)| {
                    (x / zoom, y / zoom)
                });
            shell.graph_view.node_positions.insert(node.id(), position);
        }
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("graph-sidechain-{mode}.png")));
    // The same fixture through the other graph views, for
    // the sidechain labels they already render.
    shell.update(cx, |s, cx| s.set_page(Page::Matrix, cx));
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("matrix-sidechain-{mode}.png")));
    shell.update(cx, |s, cx| s.set_page(Page::Mixer, cx));
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("mixer-sidechain-{mode}.png")));
}

/// `MOIREN_CAPTURE_METERS`: the Mixer page's steady-state cadence, optional
/// drag sweep, state captures, echo probe and status panels.
pub(super) async fn mixer_capture_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    // Let startup settle before the steady-state cadence is measured.
    cx.background_executor()
        .timer(Duration::from_millis(1200))
        .await;
    // `MOIREN_CAPTURE_DRAG` traces a live fader gesture instead of
    // the steady state: `pan` sweeps it with touchpad pixel scrolls,
    // `inspector` drags with the inspector open on the dragged strip,
    // any other value drags with the inspector closed.
    let (sweep, inspector, label, suffix) =
        match std::env::var("MOIREN_CAPTURE_DRAG").ok().as_deref() {
            None => (None, false, "Steady", ""),
            Some("pan") => (Some(Sweep::Pan), false, "Pan", "-pan"),
            Some("inspector") => (Some(Sweep::Drag), true, "Drag", "-drag-inspector"),
            Some(_) => (Some(Sweep::Drag), false, "Drag", "-drag"),
        };
    for (name, width, height) in [("comfortable", 1440., 900.), ("compact", 1024., 720.)] {
        window
            .update(cx, |_, window, _| {
                window.resize(size(px(width), px(height)))
            })
            .unwrap();
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
        shell.update(cx, |shell, cx| {
            shell.set_page(Page::Mixer, cx);
            shell.chrome.inspector_open = false;
            if inspector {
                shell.selection.node = shell.mixer.presentation.order.first().copied();
                shell.open_inspector();
            }
            cx.notify();
        });
        // Exclude resize and inspector spring settling from steady-state
        // cadence. Keep the historical three-second default reproducible.
        cx.background_executor().timer(Duration::from_secs(1)).await;
        #[cfg(feature = "ui-profiler")]
        let mut frames = cx.update(|cx| performance::PlatformTrace::new(cx, window.window_id()));
        let before = shell.read_with(cx, |shell, cx| {
            let mut trace = shell.trace.borrow_mut();
            trace.start_sample();
            (
                trace.strip_renders,
                trace.meter_paints,
                trace.inspector_renders,
                shell.state.read(cx).snapshot.graph.candidate_revision,
            )
        });
        let seconds = std::env::var("MOIREN_CAPTURE_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(3)
            .clamp(1, 60);
        if let Some(sweep) = sweep {
            let press = shell.read_with(cx, fader_press);
            let until = std::time::Instant::now() + Duration::from_secs(seconds);
            match press {
                Some(press) => {
                    // Inactive windows throttle frame callbacks to
                    // ~30 fps; the sweep must run at display rate.
                    let _ = cx.update_window(window, |_, window, cx| {
                        window.activate_window();
                        sweep_fader(window, press, sweep, until, cx)
                    });
                }
                None => failed.store(true, std::sync::atomic::Ordering::Relaxed),
            }
        }
        for _ in 0..seconds * 4 {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            // Drain the bounded journal regularly; serialize only after
            // measurement so JSON work cannot masquerade as render cost.
            #[cfg(feature = "ui-profiler")]
            frames.collect();
        }
        #[cfg(feature = "ui-profiler")]
        frames
            .write(&directory.join(format!("platform-{name}{suffix}.json")))
            .unwrap();
        shell.read_with(cx, |shell, cx| {
            let trace = shell.trace.borrow();
            let revisions = shell.state.read(cx).snapshot.graph.candidate_revision - before.3;
            eprintln!("{label} {name}: strip renders={}, inspector renders={}, meter paints={}, revisions={revisions}",
                trace.strip_renders - before.0, trace.inspector_renders - before.2,
                trace.meter_paints - before.1);
            trace.write(&directory.join(format!("meter-{name}{suffix}.json"))).unwrap();
        });
        capture(cx, directory.join(format!("mixer-{name}{suffix}.png")));
    }
    shell.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let snapshot = &state.snapshot;
        eprintln!(
            "Native capture: phase={:?}, live={}, visible={}, nodes={}",
            snapshot.phase,
            snapshot
                .graph
                .nodes
                .iter()
                .filter(|node| state.node_meters.channel_levels(node.id).is_some())
                .count(),
            shell.metering.node_meter_points.borrow().len(),
            snapshot.graph.nodes.len()
        );
    });
    if std::env::var_os("MOIREN_CAPTURE_STATES").is_some() {
        mixer_states::capture(window, shell, directory, capture, cx)
            .await
            .expect("Mixer state captures");
    }
    if std::env::var_os("MOIREN_CAPTURE_ECHO").is_some() {
        echo_probe(shell, cx).await;
    }
    if std::env::var_os("MOIREN_CAPTURE_STATUS").is_some() {
        status_panels(session, cx).await;
    }
}

/// The default capture set: every page at both review sizes, the device
/// override and devices tabs, the settings sections and the audio recovery
/// fixture.
pub(super) async fn page_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        failed,
        ..
    } = *session;
    for (name, width, height) in [("comfortable", 1440., 900.), ("compact", 1024., 720.)] {
        let viewport = size(px(width), px(height));
        let _ = window.update(cx, |_, window, _| window.resize(viewport));
        settle(window, shell, Some(viewport), failed, cx).await;
        for page in [Page::Graph, Page::Mixer, Page::Matrix, Page::Devices] {
            page_shot(session, name, page, cx).await;
        }
        device_override_shot(session, name, cx).await;
        for (tab_name, tab) in [
            (
                "devices-inputs",
                crate::ui::pages::devices::DeviceTab::Inputs,
            ),
            (
                "devices-exports",
                crate::ui::pages::devices::DeviceTab::Exports,
            ),
            ("devices-clock", crate::ui::pages::devices::DeviceTab::Clock),
        ] {
            device_tab_shot(session, name, tab_name, tab, cx).await;
        }
        shell.update(cx, |s, cx| {
            s.devices.device_tab = crate::ui::pages::devices::DeviceTab::Outputs;
            cx.notify();
        });
        let _ = window.update(cx, |_, window, cx| {
            shell.update(cx, |s, cx| {
                s.set_page(Page::Graph, cx);
                s.open_settings(window, cx);
            });
        });
        for (suffix, section) in [
            ("settings", settings::Section::Audio),
            ("settings-interface", settings::Section::Interface),
            ("settings-plugins", settings::Section::Plugins),
            ("settings-diagnostics", settings::Section::Diagnostics),
        ] {
            settings_shot(session, name, suffix, section, cx).await;
        }
        #[cfg(windows)]
        if std::env::var_os("MOIREN_CAPTURE_AUDIO_RECOVERY").is_some() {
            audio_recovery_shot(session, name, cx).await;
        }
    }
}

/// One page at one review size.
pub(super) async fn page_shot(
    session: &CaptureSession<'_>,
    name: &str,
    page: Page,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |s, cx| s.set_page(page, cx));
    settle(window, shell, None, failed, cx).await;
    if page == Page::Mixer {
        shell.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            let snapshot = &state.snapshot;
            let live = snapshot
                .graph
                .nodes
                .iter()
                .filter(|node| state.node_meters.levels(node.id).is_some())
                .count();
            eprintln!(
                "Native mixer meters: {live}/{} live, {} visible, {} topics, phase {:?}",
                snapshot.graph.nodes.len(),
                shell.metering.node_meter_points.borrow().len(),
                snapshot.signal_topics.node_levels.len(),
                snapshot.phase,
            );
        });
    }
    capture(
        cx,
        directory.join(format!("{name}-{}.png", page.title().to_lowercase())),
    );
}

/// The Devices page with a real catalog row inspected, its override kept as a
/// draft.
pub(super) async fn device_override_shot(
    session: &CaptureSession<'_>,
    name: &str,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    // Inspect a real catalog row without binding resources or
    // submitting any audio request. The override stays a draft.
    shell.update(cx, |s, cx| {
        let id = s
            .state
            .read(cx)
            .snapshot
            .catalog
            .outputs
            .first()
            .map(|row| row.endpoint_id.clone());
        if let Some(id) = id {
            s.inspect_device(id.clone(), cx);
            settings::device_stream_mut(
                &mut s.settings.editor.device.audio,
                settings::Direction::Output,
                &id,
            );
        }
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("{name}-device-override.png")));
}

/// One Devices tab at one review size.
pub(super) async fn device_tab_shot(
    session: &CaptureSession<'_>,
    name: &str,
    tab_name: &str,
    tab: crate::ui::pages::devices::DeviceTab,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |s, cx| {
        s.devices.device_tab = tab;
        s.devices.selected_device = None;
        s.devices.selected_export = None;
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("{name}-{tab_name}.png")));
}

/// One Settings section at one review size.
pub(super) async fn settings_shot(
    session: &CaptureSession<'_>,
    name: &str,
    suffix: &str,
    section: settings::Section,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |s, cx| {
        s.settings.editor.section = section;
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("{name}-{suffix}.png")));
}

/// `MOIREN_CAPTURE_AUDIO_RECOVERY`: the Audio settings section showing the
/// fixture's exclusive-stream open failures.
#[cfg(windows)]
pub(super) async fn audio_recovery_shot(
    session: &CaptureSession<'_>,
    name: &str,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        shell,
        directory,
        capture,
        ..
    } = *session;
    let previous = shell.update(cx, |s, cx| {
        s.settings.editor.section = settings::Section::Audio;
        let previous = s.state.read(cx).snapshot.clone();
        let failed = audio_recovery_fixture(&previous);
        s.state
            .update(cx, |state, _| state.snapshot = std::sync::Arc::new(failed));
        cx.notify();
        previous
    });
    capture(cx, directory.join(format!("{name}-audio-recovery.png")));
    shell.update(cx, |s, cx| {
        s.state.update(cx, |state, _| state.snapshot = previous);
        cx.notify();
    });
}

/// The Graph page's remaining scenes: camera zooms, the fault tooltip,
/// binding menu, spectrum card, inspector shots, compressor inspector and the
/// node-family overview.
pub(super) async fn graph_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession { window, shell, .. } = *session;
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        let order = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .topological_order()
            .unwrap();
        for (index, id) in order.iter().enumerate() {
            let position = match index {
                0 => (30., 175.),
                1 => (290., 575.),
                2 => (480., 35.),
                _ => (810. + index.saturating_sub(3) as f32 * 250., 175.),
            };
            shell.graph_view.node_positions.insert(*id, position);
        }
        cx.notify();
    });
    for (name, zoom) in [
        ("graph-fit", None),
        ("graph-quarter", Some(0.25)),
        ("graph-fractional", Some(0.89)),
        ("graph-native-size", Some(1.)),
        ("graph-double", Some(2.)),
    ] {
        camera_shot(session, name, zoom, cx).await;
    }
    fault_tooltip_shot(session, cx).await;
    binding_menu_shot(session, cx).await;
    spectrum_shot(session, cx).await;
    let viewport = size(px(1440.), px(900.));
    let _ = window.update(cx, |_, window, _| window.resize(viewport));
    for (name, page) in [
        ("node-inspector", Page::Graph),
        ("mixer-inspector", Page::Mixer),
        ("connection-inspector", Page::Graph),
    ] {
        inspector_shot(session, name, page, viewport, cx).await;
    }
    compressor_inspector_shot(session, cx).await;
    node_families_shot(session, cx).await;
}

/// One Graph camera preset.
pub(super) async fn camera_shot(
    session: &CaptureSession<'_>,
    name: &str,
    zoom: Option<f32>,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |shell, cx| {
        shell.graph_view.camera = match zoom {
            Some(zoom) => Camera {
                pan_x: 24.,
                pan_y: 64.,
                zoom,
                adjusted: true,
            },
            None => Camera::default(),
        };
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join(format!("{name}.png")));
}

/// The first card faulted and hovered, as the service's fault would show it.
pub(super) async fn fault_tooltip_shot(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        shell,
        directory,
        capture,
        ..
    } = *session;
    // Card states speak through the outline alone, and the fault
    // tooltip follows the hovered card (design 18 B1): fault the
    // first card the way the service would and hover it. No
    // await before the capture — the control-side poll would
    // put the service's own snapshot back — and `capture`
    // draws synchronously, so the rebuilt panel shows the fault
    // outline and the meter frame the tooltip in that draw.
    shell.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x: 24.,
            pan_y: 64.,
            zoom: 1.,
            adjusted: true,
        };
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        let id = snapshot.graph.graph.topological_order().unwrap()[0];
        std::sync::Arc::make_mut(&mut snapshot.graph)
            .faults
            .push(crate::service::GraphFault {
                subject: crate::service::GraphSubject::Node(id),
                cause: "Output endpoint unavailable".into(),
                hint: Some("Choose another output".into()),
            });
        shell.state.update(cx, |state, _| {
            state.snapshot = std::sync::Arc::new(snapshot)
        });
        shell.graph_view.hovered_node = Some(id);
        cx.notify();
    });
    capture(cx, directory.join("graph-fault-tooltip.png"));
    shell.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        std::sync::Arc::make_mut(&mut snapshot.graph).faults.clear();
        shell.state.update(cx, |state, _| {
            state.snapshot = std::sync::Arc::new(snapshot)
        });
        shell.graph_view.hovered_node = None;
        cx.notify();
    });
}

/// The output card's endpoint menu anchored on its binding chip.
pub(super) async fn binding_menu_shot(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        shell,
        directory,
        capture,
        ..
    } = *session;
    // The output card's binding chip hangs its endpoint menu off
    // the chip rect the last canvas prepaint published.
    shell.update(cx, |shell, cx| {
        let sink = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Sink)
            .map(|node| node.id());
        let anchor = shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|node| node.node_id.is_some() && node.node_id == sink)?;
            let chip = frame.nodes[index].chip.as_ref()?;
            Some(frame.window_rect(chip.bounds))
        });
        if let (Some(node), Some(anchor)) = (sink, anchor) {
            shell.graph_view.binding_menu = Some(graph::BindingMenu { node, anchor });
            cx.notify();
        }
    });
    capture(cx, directory.join("graph-binding-menu.png"));
    shell.update(cx, |shell, cx| {
        shell.graph_view.binding_menu = None;
        cx.notify();
    });
}

/// The spectrum analyzer's live body with an injected curve.
pub(super) async fn spectrum_shot(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        shell,
        directory,
        capture,
        ..
    } = *session;
    // The spectrum analyzer's live body (design 18 B3): put an
    // analyzer on the canvas and hand it a curve the way a
    // relayed window would — synchronously, so the rebuilt
    // panel and the meter frame both paint it in this draw.
    let analyzer = shell.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
        let id = graph
            .graph
            .create_node(moiren_core::graph::NodeKind::SpectrumAnalyzer, 2)
            .expect("analyzer card");
        graph.nodes.push(crate::service::GraphNodeState {
            id,
            label: "Spectrum analyzer".into(),
            gain: 1.,
            pan: 0.,
            mono: false,
            swap: false,
            mixer: Default::default(),
            compressor: Default::default(),
            builtin: crate::service::BuiltinState::SpectrumAnalyzer(Default::default()),
            source: None,
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        });
        shell.graph_view.node_positions.insert(id, (420., 230.));
        let curve = demo_spectrum_curve();
        shell.state.update(cx, |state, _| {
            state.snapshot = std::sync::Arc::new(snapshot);
            state.node_spectra.inject_curve(id, &curve);
        });
        cx.notify();
        id
    });
    capture(cx, directory.join("graph-spectrum.png"));
    shell.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
        let _ = graph.graph.remove_node(analyzer);
        graph.nodes.retain(|node| node.id != analyzer);
        shell.graph_view.node_positions.remove(&analyzer);
        shell.state.update(cx, |state, _| {
            state.snapshot = std::sync::Arc::new(snapshot)
        });
        cx.notify();
    });
}

/// One inspector shot: the node, mixer or connection inspector.
pub(super) async fn inspector_shot(
    session: &CaptureSession<'_>,
    name: &str,
    page: Page,
    viewport: Size<Pixels>,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |shell, cx| {
        shell.set_page(page, cx);
        shell.graph_view.camera = crate::ui::pages::Camera::default();
        shell.chrome.sidebar_open = page == Page::Graph;
        shell.chrome.inspector_open = true;
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .map(|node| node.id());
        shell.selection.node = gain;
        shell.selection.route = None;
        if name == "connection-inspector" {
            shell.selection.node = None;
            let state = shell.state.read(cx);
            shell.selection.route = state
                .snapshot
                .graph
                .graph
                .edges()
                .first()
                .map(|edge| (edge.src_port(), edge.dst_port()));
        }
        cx.notify();
    });
    settle(window, shell, Some(viewport), failed, cx).await;
    capture(cx, directory.join(format!("{name}.png")));
    if name == "node-inspector" {
        inspector_accordion_shot(session, viewport, cx).await;
    }
}

/// The node inspector's runtime-observation accordion at the compact size.
pub(super) async fn inspector_accordion_shot(
    session: &CaptureSession<'_>,
    viewport: Size<Pixels>,
    cx: &mut AsyncApp,
) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    let compact = size(px(1024.), px(720.));
    let _ = window.update(cx, |_, window, _| window.resize(compact));
    // Entering compact mode closes the sidebars. Reopen after that transition.
    settle(window, shell, Some(compact), failed, cx).await;
    shell.update(cx, |shell, cx| {
        shell.open_inspector();
        shell.inspector.update(cx, |inspector, _| {
            inspector.toggle_section(crate::ui::inspector::InspectorSection::RuntimeObservation)
        });
        cx.notify();
    });
    settle(window, shell, Some(compact), failed, cx).await;
    capture(cx, directory.join("inspector-accordion.png"));
    let _ = window.update(cx, |_, window, _| window.resize(viewport));
    shell.update(cx, |shell, cx| {
        shell.inspector.update(cx, |inspector, _| {
            inspector.toggle_section(crate::ui::inspector::InspectorSection::RuntimeObservation)
        });
        cx.notify();
    });
}

/// Adds a Compressor node and captures its inspector.
pub(super) async fn compressor_inspector_shot(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    shell.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Compressor,
                channels: 2,
            }))
        });
    });
    settle(window, shell, None, failed, cx).await;
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.inspector_open = true;
        shell.chrome.sidebar_open = true;
        shell.selection.node = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Compressor)
            .map(|node| node.id());
        if let Some(key) = shell.selection.node {
            shell.graph_view.node_positions.insert(key, (480., 370.));
        }
        shell.graph_view.camera = crate::ui::pages::Camera::default();
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join("compressor-inspector.png"));
}

/// Adds Source and Bus nodes and captures the node-family overview.
pub(super) async fn node_families_shot(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    for kind in [
        moiren_core::graph::NodeKind::Source,
        moiren_core::graph::NodeKind::Bus,
    ] {
        shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                    kind,
                    channels: 2,
                }));
            });
        });
        settle(window, shell, None, failed, cx).await;
    }
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.selection.route = None;
        shell.selection.node = None;
        shell.graph_view.camera = Camera {
            pan_x: 24.,
            pan_y: 64.,
            zoom: 1.,
            adjusted: true,
        };
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let ids = graph
            .nodes()
            .iter()
            .map(|node| node.id())
            .collect::<Vec<_>>();
        for (index, id) in ids.iter().enumerate() {
            shell.graph_view.node_positions.insert(
                *id,
                (
                    40. + (index % 4) as f32 * 330.,
                    120. + (index / 4) as f32 * 190.,
                ),
            );
        }
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    capture(cx, directory.join("node-families.png"));
}

/// Core pages at the minimum window floor (`WINDOW_MIN_WIDTH × WINDOW_MIN_HEIGHT`,
/// 940×600 logical), run right after `page_scenes` on the clean default
/// session and restoring the 1024×720 viewport before `graph_scenes`.
pub(super) async fn floor_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        failed,
        ..
    } = *session;
    let viewport = size(px(theme::WINDOW_MIN_WIDTH), px(theme::WINDOW_MIN_HEIGHT));
    let _ = window.update(cx, |_, window, _| window.resize(viewport));
    settle(window, shell, Some(viewport), failed, cx).await;
    for page in [Page::Graph, Page::Mixer, Page::Matrix, Page::Devices] {
        page_shot(session, "floor", page, cx).await;
    }
    let _ = window.update(cx, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.set_page(Page::Graph, cx);
            s.open_settings(window, cx);
        });
    });
    settings_shot(session, "floor", "settings", settings::Section::Audio, cx).await;
    let compact = size(px(1024.), px(720.));
    let _ = window.update(cx, |_, window, _| window.resize(compact));
    settle(window, shell, Some(compact), failed, cx).await;
}
