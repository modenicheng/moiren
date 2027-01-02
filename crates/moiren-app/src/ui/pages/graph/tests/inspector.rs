use super::*;

#[gpui_kit::test]
fn compressor_inspector_edits_only_its_selected_node_and_hides_on_other_selection(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::GraphEdit;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Compressor,
                channels: 2,
            }))
        })
    });
    // Both waits below share the original single 3s budget.
    let budget = Instant::now() + Duration::from_secs(3);
    let id = wait_for(budget.saturating_duration_since(Instant::now()), || {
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
                .find(|node| node.kind() == NodeKind::Compressor)
                .map(|node| node.id())
        })
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("compressor-1").visible());
        assert!(window.try_find("compressor-input-0").is_none());
        window.click("compressor-1", cx);
        window.render_frame(cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |state, cx| {
                state.set_value("-30", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    });
    let remaining = budget.saturating_duration_since(Instant::now());
    wait_until(remaining, || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .compressor
                .threshold_db
                == -30.
        })
    });
    view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot.graph;
        assert!(
            snapshot
                .nodes
                .iter()
                .filter(|node| node.id != id)
                .all(|node| node.compressor == Default::default())
        );
        let gain = snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Gain)
            .unwrap()
            .id();
        shell.selection.node = Some(gain);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("compressor-1").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_hosts_the_headline_visualization_for_eq_and_dynamics(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // The EQ inspector hosts the draggable curve editor and the Q readout.
    let eq = add_node(&view, cx, NodeKind::Eq);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(eq);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("eq-editor").visible());
        assert!(window.find("eq-q-dial").visible());
    });
    cx.update(|window, cx| window.click("eq-add-band", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(eq)
            .and_then(|entry| entry.builtin.eq())
            .is_some_and(|settings| settings.bands.len() == 2)
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("eq-frequency-1-dial").visible());
        window.click("eq-toggle-band", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(eq)
            .and_then(|entry| entry.builtin.eq())
            .is_some_and(|settings| !settings.bands[1].enabled)
    });
    // The dynamics family hosts the static transfer curve instead.
    let compressor = add_node(&view, cx, NodeKind::Compressor);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(compressor);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("dynamics-curve").visible());
        assert!(window.try_find("eq-editor").is_none());
    });
    // A node kind without a headline keeps the inspector unchanged.
    let gain = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(gain);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find("dynamics-curve").is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn recorder_library_spawn_paints_strip_and_inspector_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // The recorder template sits below the fold of the default library
    // viewport; scroll the library panel to reveal it.
    render(cx);
    cx.update(|window, cx| {
        window.scroll(
            "node-library-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-1200.))),
            cx,
        )
    });
    render(cx);
    cx.update(|window, cx| window.click("add-Recorder", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Recorder)
                .map(|node| node.id())
        })
    });
    // The spawn selects the node, so the inspector mounts the recorder
    // controls (transport, format selector, directory, buffer) immediately.
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("recorder-start").visible());
        assert!(window.find("recorder-format-wav").visible());
        assert!(window.find("recorder-format-mp3").visible());
        assert!(window.find("recorder-directory").visible());
        assert!(window.find("recorder-elapsed").visible());
        assert!(window.find("recorder-remaining").visible());
        assert!(window.try_find("recorder-stop").is_none());
        // The redesign's section skeleton: the transport mirror rides right
        // under the status header, then the SESSION, OUTPUT, and BUFFER
        // group headers stack in order.
        let status = window.find("recorder-status").bounds();
        let transport = window.find("recorder-transport").bounds();
        let session = window.find("recorder-group-session").bounds();
        let output = window.find("recorder-group-output").bounds();
        let buffer = window.find("recorder-group-buffer").bounds();
        let expand = window.find("recorder-expand").bounds();
        assert!(expand.right() <= buffer.right());
        assert!(
            transport.origin.y > status.origin.y,
            "the quick transport follows the status header"
        );
        assert!(session.origin.y > transport.origin.y);
        assert!(output.origin.y > session.origin.y);
        assert!(buffer.origin.y > output.origin.y);
    });
    // Switching the format preference must repaint the selector, persist, and
    // mount the encoding knobs: bitrate ladder for CBR, quality for VBR.
    cx.update(|window, cx| window.click("recorder-format-mp3", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_format(),
            crate::service::RecordingFormat::Mp3
        );
        assert_eq!(shell.recording_mp3().bitrate_kbps, 256);
    });
    cx.update(|window, cx| window.click("recorder-mp3-bitrate-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.recording_mp3().bitrate_kbps, 320);
    });
    cx.update(|window, cx| window.click("recorder-mp3-vbr", cx));
    render(cx);
    cx.update(|window, _| assert!(window.find("recorder-mp3-quality-up").visible()));
    cx.update(|window, cx| window.click("recorder-mp3-quality-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_mp3().mode,
            moiren_recorder::Mp3Mode::Vbr { quality: 3 }
        );
    });
    // FLAC mounts its own knob group: the level stepper walks 0..=8 and
    // persists like every other preference-level setting.
    cx.update(|window, cx| window.click("recorder-format-flac", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_format(),
            crate::service::RecordingFormat::Flac
        );
        assert_eq!(shell.recording_flac().level, 5);
    });
    cx.update(|window, cx| window.click("recorder-flac-level-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.recording_flac().level, 6);
    });
    // Starting without a native backend surfaces the fallback error instead
    // of panicking; the recording domain entry keeps the node usable.
    cx.update(|window, cx| window.click("recorder-start", cx));
    wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        Some(view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .recordings
                .iter()
                .any(|entry| {
                    entry.node == id
                        && matches!(entry.phase, crate::service::RecordingPhase::Failed)
                })
        }))
    });
    render(cx);
    finish_service(runtime);
}

/// The failed session's diagnostic renders in its wash container: padded
/// past the bare text line, between the status header and the SESSION group.
/// The core driver's fallback start records a graph fault rather than a
/// session entry, so the failed entry is crafted directly.
#[gpui_kit::test]
fn failed_recorder_session_wraps_the_diagnostic_in_its_wash_container(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1200.))));
    let id = add_node(&view, cx, NodeKind::Recorder);
    view.update(cx, |shell, cx| {
        shell.selection.nodes.clear();
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    finish_service(runtime);
    // The crafted failure: a raw diagnostic, three dropped frames, no file.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            snapshot.recordings.push(crate::service::RecordingSnapshot {
                node: id,
                phase: crate::service::RecordingPhase::Failed,
                file_name: String::new(),
                path: std::path::PathBuf::new(),
                sample_rate: 0,
                recorded_secs: 0,
                remaining_secs: None,
                dropped_frames: 3,
                error: Some("audio engine is not running".into()),
            });
        });
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        let error = window.find("recorder-error");
        assert!(
            error.visible(),
            "the failed session surfaces its diagnostic"
        );
        let padded = px(crate::ui::theme::TEXT_SM) + px(2. * crate::ui::theme::SPACE_2);
        assert!(
            error.bounds().size.height >= padded,
            "the diagnostic sits in its padded container: {:?}",
            error.bounds()
        );
        let status = window.find("recorder-status").bounds();
        let transport = window.find("recorder-transport").bounds();
        let session = window.find("recorder-group-session").bounds();
        assert!(
            error.bounds().origin.y > status.origin.y,
            "the error block follows the status header"
        );
        assert!(
            error.bounds().origin.y < transport.origin.y,
            "the error block precedes the quick transport"
        );
        assert!(
            error.bounds().origin.y < session.origin.y,
            "the error block precedes the SESSION group"
        );
    });
}

#[gpui_kit::test]
fn builtin_library_creation_opens_real_inspector_controls_and_updates_candidate_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    cx.update(|window, cx| window.click("add-Parametric EQ", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Eq)
                .map(|node| node.id())
        })
    });

    cx.update(|window, cx| {
        assert!(window.find("eq-frequency-dial").visible());
        window.click("eq-frequency", cx);
        window.render_frame(cx);
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |input, cx| {
                input.set_value("1100 Hz", window, cx);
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
            .and_then(|node| node.builtin.eq())
            .is_some_and(|settings| settings.bands[0].frequency_hz == 1_100.)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.active_revision, None);
        assert_eq!(
            graph.node(id).unwrap().builtin.eq().unwrap().bands[0].frequency_hz,
            1_100.
        );
    });

    finish_service(runtime);
}

/// Publishes the deterministic class catalog: two input rows (one physical,
/// one owned by a VAD export) and one process. Replaces the tables so the
/// assertions hold regardless of the host machine's real devices.
fn publish_class_catalog(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    publish_snapshot(view, cx, |snapshot| {
        let catalog = Arc::make_mut(&mut snapshot.catalog);
        catalog.inputs = vec![
            crate::service::DeviceRow {
                endpoint_id: "probe-mic".into(),
                name: "Probe mic".into(),
            },
            crate::service::DeviceRow {
                endpoint_id: "probe-vad".into(),
                name: "Probe VAD".into(),
            },
        ];
        catalog.vad_endpoints.insert(
            moiren_engine::node::VirtualEndpointId::from_bytes([0x42; 16]),
            "probe-vad".into(),
        );
    });
}

/// Clicks a library card and waits for the spawned Source node (the one
/// beyond the rig's own sources), selected with its inspector mounted.
fn spawn_source_template(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    card: &str,
) -> moiren_core::graph::NodeId {
    use moiren_core::graph::NodeKind;
    let before: Vec<_> = view.update(cx, |shell, cx| {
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
            .collect()
    });
    cx.update(|window, cx| window.click(gpui_kit::SharedString::from(card), cx));
    wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let spawned: Vec<_> = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .filter(|node| node.kind() == NodeKind::Source && !before.contains(&node.id()))
                .map(|node| node.id())
                .collect();
            (spawned.len() == 1).then(|| spawned[0])
        })
    })
}

/// The OBS-style split's full chain (2026-11-13): clicking the Virtual
/// device card spawns a Source node, auto-selects it, mounts its inspector,
/// and the picker offers only virtual rows — never physical, process, or
/// tone entries. Binding the VAD row lands a physical binding to the owned
/// endpoint, and clearing pins the class so the node stays virtual.
#[gpui_kit::test]
fn virtual_device_template_spawns_a_class_filtered_source_picker(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);
    let id = spawn_source_template(&view, cx, "add-Virtual device");
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::super::node_catalog::SourceClass::Virtual)
        );
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(
            window.find("create-virtual-playback").visible(),
            "the source can create its own playback device"
        );
        assert!(
            window.try_find("bind-input-probe-mic").is_none(),
            "physical rows stay out of the virtual class"
        );
        assert!(
            window.try_find("bind-tone").is_none(),
            "the generator belongs to tone nodes only"
        );
        assert!(window.try_find("refresh").is_none());
    });
    // The card icon is identity-driven, not binding-driven: the node wears
    // the virtual glyph while unbound.
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|node| node.node_id == Some(id))
        .expect("spawned card");
    assert_eq!(
        card.icon,
        Some(super::super::node_catalog::VIRTUAL_DEVICE_ICON)
    );
    // Undo removes the spawn, redo restores it — with the template class
    // intact, because class entries outlive their node (ids never repeat).
    // The spawn is the only journal entry so far, so one step each way.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::UndoGraph);
        });
    });
    wait_for_graph(&view, cx, |graph| graph.node(id).is_none());
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::super::node_catalog::SourceClass::Virtual),
            "undo keeps the class entry for the redo to restore"
        );
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::RedoGraph);
        });
    });
    wait_for_graph(&view, cx, |graph| graph.node(id).is_some());
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::super::node_catalog::SourceClass::Virtual),
            "redo restores the spawn with its template class"
        );
    });
    // The undo dropped the selection with the node and the redo does not
    // bring it back — select the card again like a user would before
    // driving its inspector.
    view.update(cx, |shell, cx| {
        shell.selection.nodes.clear();
        shell.selection.nodes.insert(id);
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    // The undo/redo acks carried the service's real catalog again; re-pin
    // the deterministic one so the virtual row is there to pick.
    publish_class_catalog(&view, cx);
    cx.update(|window, cx| window.click("create-virtual-playback", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .exports
            .iter()
            .any(|export| export.binding == Some(id))
    });
    // Clearing the binding never re-classes the node: the stored identity
    // governs, so the cleared node keeps offering the virtual rows.
    cx.update(|window, cx| window.click("unbind", cx));
    wait_for_graph(&view, cx, |graph| {
        graph.exports.len() == 1 && graph.exports[0].binding.is_none()
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(
            window.find("create-virtual-playback").visible(),
            "clearing keeps the node in the virtual class"
        );
        assert!(window.try_find("bind-input-probe-mic").is_none());
    });
    finish_service(runtime);
}

/// The physical and tone templates keep their own picker classes: a
/// physical node lists mic rows (never the VAD row or tone),
/// and a tone node offers the generator alone.
#[gpui_kit::test]
fn physical_and_tone_templates_keep_their_own_picker_classes(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);

    let physical = spawn_source_template(&view, cx, "add-Physical input");
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(window.find("bind-input-probe-mic").visible());
        assert!(
            window.try_find("bind-input-probe-vad").is_none(),
            "owned endpoints stay out of the physical class"
        );
        assert!(window.try_find("bind-tone").is_none());
    });

    // The tone template's follow-up BindSource edit must settle before the
    // catalog pin, or its ack republishes the real catalog over it.
    let tone = spawn_source_template(&view, cx, "add-Tone generator");
    wait_for_graph(&view, cx, |graph| {
        matches!(
            graph.node(tone).and_then(|entry| entry.source.clone()),
            Some(crate::service::InputSelection::Tone { .. })
        )
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(window.find("bind-tone").visible());
        assert!(window.find("unbind").visible());
        assert!(
            window.try_find("bind-input-probe-mic").is_none(),
            "the tone class offers the generator only"
        );
        assert!(window.try_find("bind-input-probe-vad").is_none());
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&physical),
            Some(&super::super::node_catalog::SourceClass::Physical)
        );
        assert_eq!(
            shell.graph_view.source_classes.get(&tone),
            Some(&super::super::node_catalog::SourceClass::Tone)
        );
    });
    finish_service(runtime);
}

/// The render sync materializes a class for source nodes that arrived
/// without one (the default rig, pre-split projects), and the stored class
/// then survives binding changes the picker never offered — the shape an
/// undo or an older project restore produces. The binding names where the
/// node is wired; it never re-classes it.
#[gpui_kit::test]
fn materialized_classes_survive_binding_changes_the_picker_never_offered(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);
    let source = view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot;
        let id = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .expect("default rig source")
            .id();
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
        id
    });
    settle_panels(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&source),
            Some(&super::super::node_catalog::SourceClass::Tone),
            "the rig's tone-bound source materializes as a tone node"
        );
    });
    // A direct rebind to a physical endpoint — the kind of state an undo
    // step or a pre-split project carries — must not re-class the node.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::BindSource {
                    node: source,
                    source: crate::service::InputSelection::Physical {
                        endpoint_id: "legacy-mic".into(),
                    },
                },
            ));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        matches!(
            graph.node(source).and_then(|entry| entry.source.clone()),
            Some(crate::service::InputSelection::Physical { endpoint_id })
                if endpoint_id == "legacy-mic"
        )
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&source),
            Some(&super::super::node_catalog::SourceClass::Tone),
            "a rebind never re-classes a materialized node"
        );
    });
    cx.update(|window, _| {
        assert!(
            window.find("bind-tone").visible(),
            "the tone picker outlives the rebind"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn channel_mapper_inspector_edits_a_weighted_matrix_candidate(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            shell
                .graph_view
                .node_search
                .update(cx, |input, cx| input.set_value("channel", window, cx));
        });
    });
    render(cx);
    cx.update(|window, cx| window.click("add-Channel mapper", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::ChannelMapper)
                .map(|node| node.id())
        })
    });

    cx.update(|window, _| {
        assert!(window.find("channel-map-edit-matrix").visible());
    });
    cx.update(|window, cx| window.click("channel-map-edit-matrix", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|node| node.builtin.channel_mapper())
            .is_some_and(|settings| settings.matrix == vec![vec![1.0, 0.0], vec![0.0, 1.0]])
    });
    cx.update(|window, _| {
        assert!(
            window
                .try_find("channel-map-matrix-out-0-in-1-up")
                .is_some()
        );
    });
    cx.update(|window, cx| window.click("channel-map-matrix-out-0-in-1-up", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|node| node.builtin.channel_mapper())
            .is_some_and(|settings| settings.matrix[0][1] == 0.25)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.active_revision, None);
        assert_eq!(
            graph
                .node(id)
                .unwrap()
                .builtin
                .channel_mapper()
                .unwrap()
                .matrix[0][1],
            0.25
        );
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_inspector_reports_observation_without_candidate_boundary_copy(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.graph.nodes()[1].id();
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("node-observation-status").visible());
        // Observation copy no longer narrates internal candidate/active state.
        assert!(window.try_find("node-observation-candidate").is_none());
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn selected_graph_inspector_node_keeps_its_level_topic_demanded(cx: &mut gpui_kit::TestAppContext) {
    let runtime = spawn_service();
    let handle = runtime.handle();
    let mut snapshot = (*initial_projection(&handle)).clone();
    let node = snapshot.graph.graph.nodes()[1].id();
    snapshot.phase = crate::service::SessionPhase::Running;
    Arc::make_mut(&mut snapshot.graph).active_revision = Some(snapshot.graph.candidate_revision);
    snapshot
        .signal_topics
        .node_levels
        .insert(node, snapshot.signal_topics.tone_output.clone());
    let topic = snapshot.signal_topics.node_levels[&node].clone();
    let state = cx.new(|_| UiState::new(handle.clone(), Arc::new(snapshot)));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.metering.node_meter_points.borrow_mut().clear();
        // Frame-driven pumping may already have created the subscription
        // for the canvas-visible node, so the change flag is not stable
        // here; the selected node must end up demanded either way.
        shell.update_node_meters(true, cx);
        assert_eq!(
            shell.state.read(cx).node_meters.status(node),
            crate::ui::monitoring::MeterStatus::NoPublisher,
            "selected node keeps its subscription polled"
        );
        cx.notify();
    });
    wait_until(Duration::from_secs(2), || topic.business_subscribers() != 0);
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
        assert!(shell.state.read(cx).node_meters.levels(node).is_none());
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
    });
    // The subscription survives a short invisibility gap (viewport flaps must
    // not reset the RT window), then demand releases; drive pumps while
    // waiting because the closure sees no display frames.
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        topic.business_subscribers() == 0
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn selected_node_level_demand_follows_the_inspector_meter_surface(
    cx: &mut gpui_kit::TestAppContext,
) {
    use std::sync::atomic::Ordering;

    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    // A real running session keeps every published snapshot in the Running
    // phase, so the demand can be exercised in every direction (a crafted
    // snapshot is replaced by the live idle service on the first poll).
    let backend = FakeBackend::default();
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
    let topic = snapshot.signal_topics.node_levels[&node].clone();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // On the Graph page the inspector renders the selected node's meter:
    // the selection demands its level topic.
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    wait_until(Duration::from_secs(3), || topic.business_subscribers() != 0);
    // On the Matrix page the inspector also renders the selected node's meter
    // when no route is selected, so the demand stays live.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Matrix);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    assert_ne!(topic.business_subscribers(), 0);
    // The Devices page has no node inspector meter surface: with the pump
    // gate still open and the node still selected, the demand must release
    // there instead of riding the selection forever (SD-9).
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Devices);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    // Drive open-gate pumps while waiting: the grace must expire because no
    // surface on this page re-inserts the node, selection included.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.update_node_meters(true, cx);
        });
        topic.business_subscribers() == 0
    });
    // Back on the Graph page the meter surface returns and takes the
    // selection's demand with it.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    wait_until(Duration::from_secs(3), || topic.business_subscribers() != 0);

    finish_service(runtime);
}

/// Issue #118: the inspector's runtime-observation readout renders from
/// `node_meters`, which the metering pump updates without notifying the
/// shell — unkeyed, the cached panel froze the texts it was built with.
/// The pump now samples the readout into `InspectorKey` (status transitions
/// immediately, Peak/RMS texts on a cadence), so the panel must follow the
/// stream's status through a stall and recovery while the selection holds.
#[gpui_kit::test]
fn inspector_observation_readout_follows_meter_status_changes(cx: &mut gpui_kit::TestAppContext) {
    use std::sync::atomic::Ordering;

    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    use crate::ui::monitoring::{MeterStatus, observation::observation_snapshot};

    // A real running session publishes real level windows; the constant
    // source converges on stable texts, so the readout's wake path is the
    // status transitions alone (stall, then recovery).
    let backend = FakeBackend::default();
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
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        shell.set_page(pages::Page::Graph, cx);
        shell.metering.node_meter_points.borrow_mut().clear();
        cx.notify();
    });
    render(cx);
    // The first sample is immediate: once levels land, the snapshot rides
    // the key and matches what a fresh build from the live table says.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            let live = observation_snapshot(
                &shell.state.read(cx).node_meters,
                node,
                shell.state.read(cx).effective_sources.reading(node),
            );
            !live.texts.is_empty() && shell.inspector.read(cx).observation.as_ref() == Some(&live)
        })
    });
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .inspector
                .read(cx)
                .observation
                .as_ref()
                .map(|s| &s.status),
            Some(&MeterStatus::Live)
        );
    });
    // The sampled snapshot rode the key and notified: fresh frames must
    // rebuild the panel with the levels the live table now holds (the first
    // build predates any window; the cached splice applies a re-keyed panel
    // on the following frame, so settle before asserting).
    settle_panels(cx);
    cx.update(|window, _| {
        assert!(window.find("node-observation-levels").visible());
    });

    // A delivery stall is a status change: it must re-key the panel at once
    // (not on the text cadence) — the stored status follows the live one.
    // (The texts keep decaying through the stall, so only the status is
    // compared here; the stored==live glue is pinned above on the constant
    // source.)
    backend_state.pause_audio.store(true, Ordering::Relaxed);
    wait_until(Duration::from_secs(10), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            shell
                .inspector
                .read(cx)
                .observation
                .as_ref()
                .is_some_and(|sampled| sampled.status == MeterStatus::Stale)
        })
    });
    // Recovery is a status change too, and the texts come back with it.
    backend_state.pause_audio.store(false, Ordering::Relaxed);
    wait_until(Duration::from_secs(5), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            shell
                .inspector
                .read(cx)
                .observation
                .as_ref()
                .is_some_and(|sampled| {
                    sampled.status == MeterStatus::Live && !sampled.texts.is_empty()
                })
        })
    });

    finish_service(runtime);
}

/// A seeded plugin-library fixture for the inspector suites: one stereo
/// plugin with two factory presets, under a stable id both the picker rows
/// and the assignment key share.
pub(super) fn preset_library_fixture_at(channels: u32) -> (crate::service::PluginLibrary, String) {
    use moiren_plugins::spec::{
        PluginBusLayout, PluginDescriptor, PluginFormat, PluginParameterSpec,
    };
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/plugins/preset-fixture.clap".into(),
        id: "org.moiren.preset".into(),
        name: "Preset Fixture".into(),
        vendor: "Moiren".into(),
        version: "1.0".into(),
        input_channels: channels,
        output_channels: channels,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    };
    let key = descriptor.stable_id();
    (
        crate::service::PluginLibrary::from_sandbox_report(
            moiren_plugins::sandbox::SandboxReport {
                descriptors: vec![moiren_plugins::sandbox::SandboxDescriptor {
                    descriptor,
                    parameters: vec![PluginParameterSpec {
                        id: 0,
                        name: "Gain".into(),
                        min: 0.0,
                        max: 1.0,
                        default: 0.25,
                        automatable: true,
                        stepped: false,
                    }],
                    latency_frames: 0,
                    presets: vec!["Flat".into(), "Loud".into()],
                }],
                failures: Vec::new(),
            },
        ),
        key,
    )
}

/// Convenience wrapper matching the preset picker's stereo fixture.
pub(super) fn preset_library_fixture() -> (crate::service::PluginLibrary, String) {
    preset_library_fixture_at(2)
}

/// The preset picker's full loop over a real service: the seeded library's
/// factory presets render as inspector rows, a click persists the selection
/// through the BindPlugin chain, and Factory default clears it again.
#[gpui_kit::test]
fn plugin_inspector_preset_picker_selects_and_persists(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (library, key) = preset_library_fixture();
    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    let id = add_node(&view, cx, NodeKind::Plugin);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);

    // Assign the fixture plugin by clicking "Choose in browser" then double-clicking
    // the fixture row in the left Plugin Browser (replace mode).
    cx.update(|window, cx| window.click("plugin-choose-in-browser", cx));
    settle_panels(cx);
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    let budget = Instant::now() + Duration::from_secs(3);
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .is_some_and(|assignment| assignment.id == key)
        })
    });

    // The preset picker renders the scanned list; picking a row persists
    // the factory-program selection.
    render(cx);
    cx.update(|window, cx| window.click("preset-1", cx));
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .and_then(|assignment| assignment.preset_program)
                == Some(1)
        })
    });
    cx.update(|window, _| assert!(window.find("preset-0").visible()));

    // Factory default clears the selection again.
    cx.update(|window, cx| window.click("preset-default", cx));
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let assignment = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .clone();
            assignment.is_some_and(|assignment| assignment.preset_program.is_none())
        })
    });
    finish_service(runtime);
}

/// The width-adaptation full loop over a real service: clicking a plugin
/// row whose bus width differs from the unwired node resizes the node in
/// the same edit, so the assignment lowers without the width fault.
#[gpui_kit::test]
fn plugin_picker_assignment_adapts_unwired_node_width(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (library, key) = preset_library_fixture_at(6);
    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    let id = add_node(&view, cx, NodeKind::Plugin);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);

    cx.update(|window, cx| window.click("plugin-choose-in-browser", cx));
    settle_panels(cx);
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    let budget = Instant::now() + Duration::from_secs(3);
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .is_some_and(|assignment| assignment.id == key)
                && snapshot.graph.graph.get_node(id).unwrap().channels() == 6
        })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_balance_rotates_relative_to_its_start_and_resets_to_center(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    let id = view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.nodes[1].id;
        shell.selection.node = Some(id);
        shell.open_inspector();
        cx.notify();
        id
    });
    settle_panels(cx);
    let (dial, meter) = cx.update(|window, _| {
        (
            window
                .find(format!("inspector-balance-{id:?}-dial"))
                .bounds()
                .center(),
            window.find(format!("inspector-meter-{id:?}")).bounds(),
        )
    });
    assert!(meter.size.height > meter.size.width);
    let mods = Modifiers::default();
    cx.simulate_mouse_down(dial, MouseButton::Left, mods);
    cx.simulate_mouse_move(dial - point(px(0.), px(10.)), Some(MouseButton::Left), mods);
    render(cx);
    let end = dial - point(px(0.), px(45.));
    cx.simulate_mouse_move(end, Some(MouseButton::Left), mods);
    cx.simulate_mouse_up(end, MouseButton::Left, mods);
    wait_for_graph(&view, cx, |graph| {
        (graph.node(id).unwrap().mixer.balance - 0.5).abs() < 1e-6
    });
    cx.simulate_click(dial, mods);
    assert_eq!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(id)
            .unwrap()
            .mixer
            .balance),
        0.5
    );
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: dial,
        modifiers: mods,
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(dial, MouseButton::Left, mods);
    wait_for_graph(&view, cx, |graph| {
        graph.node(id).unwrap().mixer.balance == 0.
    });
    finish_service(runtime);
}

/// One wheel notch over a dial in the inspector. The knob is round, so it
/// reads vertical travel only; +1 line is one notch toward the sweep's top.
fn wheel_inspector_dial(dial: Point<Pixels>, lines: f32, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(dial, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dial,
        delta: ScrollDelta::Lines(point(0., lines)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
}

/// Every stereo position in the inspector steps by the one shared stereo
/// step: a wheel notch on a Pan node's position dial, on its channel balance
/// dial and on a route's send pan dial each moves exactly
/// [`crate::ui::editors::PAN_STEP`]. All three read the same domain
/// declaration, so none of them can drift; a non-position dial's unchanged
/// 0.01 is pinned with the domain construction in the inspector-dials unit
/// tests, because a Pan node's inspector only holds stereo positions.
#[gpui_kit::test]
fn inspector_stereo_position_dials_step_the_shared_pan_step(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::editors::PAN_STEP;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let pan_node = add_node(&view, cx, moiren_core::graph::NodeKind::Pan);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(pan_node);
        shell.selection.route = None;
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_panels(cx);
    let dial = |cxf: &mut VisualTestContext, id: String| -> Point<Pixels> {
        cxf.update(|window, _| window.find(id).bounds().center())
    };
    // The Pan node's own position: one notch is 0.025 of the −1..=1 range.
    let position_dial = dial(cx, format!("inspector-node-pan-{pan_node:?}-dial"));
    wheel_inspector_dial(position_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan > 0.);
    let pan = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .pan
    });
    assert!(
        (pan - PAN_STEP).abs() < 1e-6,
        "a pan dial notch must step {PAN_STEP}, got {pan}"
    );
    wheel_inspector_dial(position_dial, -1., cx);
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan == 0.);
    // The fixed pan dial's neighbour is the node's channel balance, a stereo
    // position too: its domain is shared, so it moves by the same step.
    let balance_dial = dial(cx, format!("inspector-balance-{pan_node:?}-dial"));
    wheel_inspector_dial(balance_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| {
        graph.node(pan_node).unwrap().mixer.balance > 0.
    });
    let balance = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .mixer
            .balance
    });
    assert!(
        (balance - PAN_STEP).abs() < 1e-6,
        "a balance dial notch must step {PAN_STEP}, got {balance}"
    );
    // A Pan node's bank holds no non-position dial (gain lives on the strip
    // fader, not a rotary), so the "a non-pan dial keeps its own 0.01" half
    // of the contract is pinned where the domain is built: the inspector-dial
    // unit tests wheel a gain domain and a curved time domain at 0.01.
    // A selected route's send pan dial is a stereo position too, through the
    // same domain declaration: one notch is the same 0.025.
    let (src_port, dst_port) = view.update(cx, |shell, cx| {
        let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
        (edge.src_port(), edge.dst_port())
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.selection.route = Some((src_port, dst_port));
        cx.notify();
    });
    settle_panels(cx);
    let send_pan_of = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell.state.read(cx).snapshot.graph.graph.edges()[0]
                .params()
                .pan
        })
    };
    let send_pan_dial = dial(cx, "route-balance-dial".into());
    wheel_inspector_dial(send_pan_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| graph.graph.edges()[0].params().pan > 0.);
    assert!(
        (send_pan_of(&view, cx) - PAN_STEP).abs() < 1e-6,
        "a send pan dial notch must step {PAN_STEP}, got {}",
        send_pan_of(&view, cx)
    );
    finish_service(runtime);
}

/// The pan knob painted on a Pan node's graph card steps the same shared
/// stereo step as the inspector's pan dial: one wheel notch over the card's
/// dial is [`crate::ui::editors::PAN_STEP`], not the coarser step it had.
#[gpui_kit::test]
fn graph_card_pan_knob_wheels_the_shared_stereo_step(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::editors::PAN_STEP;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let pan_node = add_node(&view, cx, moiren_core::graph::NodeKind::Pan);
    // A flat camera keeps the card where the geometry test places it, and
    // the inspector stays shut so only the canvas paints knobs.
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.chrome.inspector_open = false;
        shell.chrome.sidebar_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 0.,
            pan_y: 0.,
            zoom: 1.,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(pan_node))
        .expect("the new pan card is laid out");
    let control = frame.world.nodes[index].knobs[0].control;
    assert_eq!(
        control,
        crate::ui::pages::graph::graph_canvas::KnobControl::PanPosition
    );
    let dial = frame.nodes[index].knobs[0].dial;
    let dot = frame.bounds.origin
        + point(
            px(dial.origin.x + dial.size.width / 2.),
            px(dial.origin.y + dial.size.height / 2.),
        );
    // A three-line Windows wheel event is one notch, just like a single line.
    cx.simulate_mouse_move(dot, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dot,
        delta: ScrollDelta::Lines(point(0., 3.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan > 0.);
    let pan = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .pan
    });
    assert!(
        (pan - PAN_STEP).abs() < 1e-6,
        "a card pan knob notch must step {PAN_STEP}, got {pan}"
    );
    finish_service(runtime);
}

/// `docs/TODO.md` #2 on the inspector's own dial editor: an entry outside the
/// domain changes nothing, keeps the user's text, stays open and shows the
/// accepted range; Escape cancels it without writing back, and a valid entry
/// in a fresh open still commits.
#[gpui_kit::test]
fn inspector_dial_refusal_keeps_the_text_until_a_valid_entry_or_escape(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // Headless windows start inactive; without activation blur/focus paths
    // are blank and real Escape dispatch would not reach the focused input.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let id = add_node(&view, cx, NodeKind::Compressor);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        window.click("compressor-1", cx);
        window.render_frame(cx);
    });
    let input = view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).dials.editing.is_some(),
            "clicking the dial readout opens the inline editor"
        );
        shell.inspector.read(cx).dials.input.clone()
    });
    let threshold = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("compressor node")
                .compressor
                .threshold_db
        })
    };
    let before = threshold(&view, cx);
    cx.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("9999", window, cx);
            cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
        window.render_frame(cx);
    });
    assert_eq!(
        threshold(&view, cx),
        before,
        "invalid dial text changes nothing"
    );
    view.update(cx, |shell, cx| {
        let dials = &shell.inspector.read(cx).dials;
        assert!(
            dials.editing.is_some(),
            "a refused dial stays open instead of silently closing"
        );
        assert_eq!(
            input.read(cx).value().as_ref(),
            "9999",
            "the user's text stays in the editor"
        );
        let hint = dials
            .refused
            .as_deref()
            .expect("a refused dial entry carries a hint");
        assert!(
            hint.contains("dB"),
            "the hint names the accepted unit: {hint}"
        );
    });

    // Escape on the focused input cancels the refused entry without
    // committing anything.
    cx.simulate_keystrokes("escape");
    render(cx);
    assert_eq!(threshold(&view, cx), before, "Escape writes nothing back");
    view.update(cx, |shell, cx| {
        let dials = &shell.inspector.read(cx).dials;
        assert!(
            dials.editing.is_none(),
            "Escape closes the refused dial editor"
        );
        assert!(dials.refused.is_none(), "Escape lifts the refusal");
    });

    // Reopen: the prefill is the published value again, and a valid entry
    // commits normally.
    cx.update(|window, cx| {
        window.click("compressor-1", cx);
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        assert!(
            !input.read(cx).value().is_empty(),
            "a reopened dial is prefilled from the snapshot"
        );
        assert!(shell.inspector.read(cx).dials.refused.is_none());
    });
    cx.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("-30", window, cx);
            cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .is_some_and(|node| node.compressor.threshold_db == -30.)
    });
    view.update(cx, |shell, cx| {
        let dials = &shell.inspector.read(cx).dials;
        assert!(
            dials.editing.is_none(),
            "a valid dial entry closes the editor"
        );
        assert!(dials.refused.is_none(), "and lifts any earlier refusal");
    });
    finish_service(runtime);
}
