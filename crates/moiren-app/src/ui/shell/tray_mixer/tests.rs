use super::{
    FLYOUT_HEIGHT, NodeKind, ServiceRuntime, TrayMixer, UiState, binding_subtitle, strip_ids,
};
use crate::ui::widgets::fader::FaderScale;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Entity, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent, SharedString,
    TestAppContext, VisualTestContext, point, px, size,
};
use std::time::Duration;

/// Poll until the snapshot satisfies `done` and no apply is in flight.
/// Headless sessions never confirm revisions, so waiting for
/// `active_revision` would never settle.
fn poll_until(
    view: &Entity<TrayMixer>,
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&crate::service::AppSnapshot) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let ready = view.update(cx, |flyout, cx| {
            flyout.state.update(cx, |state, _| state.poll());
            let snapshot = &flyout.state.read(cx).snapshot;
            snapshot.graph.pending_revision.is_none() && done(snapshot)
        });
        cx.update(|window, cx| window.render_frame(cx));
        if ready {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[gpui_kit::test]
fn opening_the_tray_preserves_the_workstation_palette(cx: &mut TestAppContext) {
    use crate::ui::theme;
    use gpui_kit::component::Theme;

    cx.update(gpui_kit::init);
    cx.update(theme::apply_component_tokens);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (_, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    handle.request_exit();
    runtime.join().unwrap();
    cx.update(|_, cx| {
        let colors = &Theme::global(cx).colors;
        assert_eq!(colors.primary, theme::accent::DEFAULT);
        assert_eq!(colors.ring, theme::border::FOCUS);
        assert_eq!(colors.danger, theme::status::DANGER);
    });
}

/// The two halves of the flyout's meter pipeline must stay wired together:
/// the strips' canvases register into the frame the hot surface reads, and
/// the hot layer paints them. The surfaces drifting apart left the flyout
/// with no meter bars at all.
#[gpui_kit::test]
fn tray_mixer_hot_layer_paints_the_strips_registered_meter_tracks(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    cx.update(|window, _| window.resize(size(px(360.), px(FLYOUT_HEIGHT))));
    cx.update(|window, cx| window.render_frame(cx));
    let (registered, painted) = view.update(cx, |flyout, cx| {
        let meters = flyout.meter_layer.read(cx).surface();
        let meters = meters.borrow();
        (meters.registered_tracks(), meters.painted_tracks())
    });
    assert!(
        registered > 0,
        "the hot surface must see the strips' registered meter tracks"
    );
    assert!(
        painted >= registered,
        "the hot layer must paint every registered track"
    );
    for width in [280., 520.] {
        cx.simulate_resize(size(px(width), px(FLYOUT_HEIGHT)));
        cx.update(|window, cx| window.render_frame(cx));
        let faders = view.read_with(cx, |flyout, cx| {
            flyout
                .faders
                .iter()
                .map(|(id, slot)| (*id, slot.state.read(cx).bounds()))
                .collect::<Vec<_>>()
        });
        cx.update(|window, _| {
            for (id, fader) in faders {
                let meter = window
                    .find(SharedString::from(format!("tray-meter-{id:?}")))
                    .bounds();
                let zero = window
                    .find(SharedString::from(format!("tray-strip-unity-{id:?}")))
                    .bounds();
                assert_eq!(meter.top(), fader.top());
                assert_eq!(meter.bottom(), fader.bottom());
                assert!(
                    (zero.top() - (meter.top() + meter.size.height * FaderScale::position(1.)))
                        .abs()
                        <= px(1.)
                );
                assert_eq!(zero.right(), meter.left());
            }
        });
    }
    handle.request_exit();
    runtime.join().unwrap();
}

#[test]
fn tray_subtitles_use_configured_device_and_virtual_export_names() {
    use crate::service::{
        AudioBackend, DeviceCatalog, DeviceRow, ExportDirection, ExportIntent, InputSelection,
        ServiceContext,
    };
    use moiren_engine::node::VirtualEndpointId;
    use std::sync::Arc;

    let mut context = ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    context.audio_settings.backend = AudioBackend::Wasapi;
    context.catalog = Arc::new(DeviceCatalog {
        inputs: vec![DeviceRow {
            endpoint_id: "mic-a".into(),
            name: "Microphone A".into(),
        }],
        outputs: vec![DeviceRow {
            endpoint_id: "speaker-b".into(),
            name: "Speakers B".into(),
        }],
        asio_drivers: vec![DeviceRow {
            endpoint_id: "asio:{interface}".into(),
            name: "Studio Interface".into(),
        }],
        ..Default::default()
    });
    let mut snapshot = crate::service::snapshot(&context);
    let entry = |kind| {
        let id = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id();
        snapshot.graph.node(id).unwrap().clone()
    };
    let mut source = entry(NodeKind::Source);
    let mut sink = entry(NodeKind::Sink);
    source.source = Some(InputSelection::Physical {
        endpoint_id: "mic-a".into(),
    });
    sink.output_endpoint_id = Some("speaker-b".into());
    assert_eq!(
        binding_subtitle(&snapshot, &source, NodeKind::Source),
        "Microphone A"
    );
    assert_eq!(
        binding_subtitle(&snapshot, &sink, NodeKind::Sink),
        "Speakers B"
    );
    sink.output_endpoint_id = Some("asio:{interface}".into());
    assert_eq!(
        binding_subtitle(&snapshot, &sink, NodeKind::Sink),
        "Studio Interface"
    );
    let exports = &mut Arc::make_mut(&mut snapshot.graph).exports;
    exports.push(ExportIntent {
        endpoint_id: VirtualEndpointId::from_bytes([1; 16]),
        direction: ExportDirection::Playback,
        name: "Game playback".into(),
        channels: 2,
        enabled: true,
        binding: Some(source.id),
    });
    assert_eq!(
        binding_subtitle(&snapshot, &source, NodeKind::Source),
        "Game playback"
    );
    sink.output_endpoint_id = None;
    assert_eq!(
        binding_subtitle(&snapshot, &sink, NodeKind::Sink),
        moiren_i18n::t!("Not bound")
    );
    assert!(binding_subtitle(&snapshot, &sink, NodeKind::Bus).is_empty());
}

#[gpui_kit::test]
fn tray_mixer_lists_audio_strips_and_applies_mute_immediately(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    cx.update(|window, _| window.resize(size(px(360.), px(FLYOUT_HEIGHT))));
    cx.update(|window, cx| window.render_frame(cx));
    let (source, dsp, sink) = view.update(cx, |flyout, cx| {
        let graph = &flyout.state.read(cx).snapshot.graph.graph;
        let node = |kind| {
            graph
                .nodes()
                .iter()
                .find(|node| node.kind() == kind)
                .unwrap()
                .id()
        };
        (
            node(NodeKind::Source),
            node(NodeKind::Gain),
            node(NodeKind::Sink),
        )
    });
    // Audio-relevant strips render; DSP shaping stays in the main mixer.
    view.update(cx, |flyout, _| {
        assert!(flyout.faders.contains_key(&source));
        assert!(flyout.faders.contains_key(&sink));
        assert!(!flyout.faders.contains_key(&dsp));
    });
    cx.update(|window, cx| {
        window.click(
            SharedString::from(format!("tray-strip-mute-{source:?}")),
            cx,
        );
    });
    // The mute edit lands in the candidate; every edit applies itself.
    poll_until(&view, cx, |snapshot| {
        snapshot
            .graph
            .node(source)
            .is_some_and(|node| node.mixer.muted)
    });
    handle.request_exit();
    runtime.join().unwrap();
}

/// The flyout's strip filter keeps every audio-bearing strip and only those:
/// the input and media-playlist sources, buses and sinks. The media playlist
/// node is a source like the input node — it owns the same channel-strip gain
/// the card's right fader and the Mixer strip edit — so the tray must list it;
/// DSP shaping (the fixed chain's Gain here) stays in the main mixer.
#[test]
fn strip_ids_lists_the_media_playlist_source_and_leaves_dsp_out() {
    use crate::service::{GraphEdit, ServiceContext};

    let mut context = ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    context
        .graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .expect("the media playlist node is accepted");
    let published = crate::service::snapshot(&context);
    let graph = &published.graph;
    let id_of = |kind| {
        graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id()
    };
    let media = id_of(NodeKind::MediaPlaylist);
    assert!(
        published
            .graph
            .node(media)
            .is_some_and(|state| state.media.is_some()),
        "the media node carries playlist state and a channel strip"
    );
    let strips = strip_ids(graph);
    assert!(
        strips.contains(&media),
        "the media playlist source belongs in the flyout"
    );
    assert!(strips.contains(&id_of(NodeKind::Source)));
    assert!(strips.contains(&id_of(NodeKind::Sink)));
    assert!(
        !strips.contains(&id_of(NodeKind::Gain)),
        "DSP shaping stays in the main mixer"
    );
    // No DSP kind may leak into the flyout through the filter.
    for node in &graph.nodes {
        if strips.contains(&node.id) {
            let kind = graph.graph.get_node(node.id).unwrap().kind();
            assert!(
                matches!(
                    kind,
                    NodeKind::Source | NodeKind::MediaPlaylist | NodeKind::Bus | NodeKind::Sink
                ),
                "unexpected flyout strip kind {kind:?}"
            );
        }
    }
}

#[gpui_kit::test]
fn tray_mixer_fader_drag_edits_the_gain(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    cx.update(|window, _| window.resize(size(px(360.), px(FLYOUT_HEIGHT))));
    cx.update(|window, cx| window.render_frame(cx));
    let source = view.update(cx, |flyout, cx| {
        let graph = &flyout.state.read(cx).snapshot.graph.graph;
        graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id()
    });
    // Press the track's midpoint and release: the press jumps the value
    // and the edit applies itself. The tray now shares the main mixer's
    // perceptual value space, so the midpoint lands near the scale's middle
    // (about -11.5 dB); derive the window from the scale instead of a
    // hardcoded amplitude range.
    let target = view.read_with(cx, |flyout, cx| {
        flyout.faders[&source].state.read(cx).bounds().center()
    });
    cx.simulate_mouse_down(target, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    let middle = FaderScale::gain(0.5);
    poll_until(&view, cx, |snapshot| {
        snapshot
            .graph
            .node(source)
            .is_some_and(|node| (middle * 0.9..middle * 1.1).contains(&node.mixer.gain))
    });
    handle.request_exit();
    runtime.join().unwrap();
}

/// Wheel and double-click go through the behavior's commit path: one wheel
/// notch is a multiplicative +1 dB, and a double click restores unity (0 dB).
/// A wheel notch is `Lines { y: 1. }` — gpui's positive wheel delta means the
/// wheel moved up, which must increase the value.
#[gpui_kit::test]
fn tray_mixer_fader_wheel_steps_and_double_click_resets(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    cx.update(|window, _| window.resize(size(px(360.), px(FLYOUT_HEIGHT))));
    cx.update(|window, cx| window.render_frame(cx));
    let source = view.update(cx, |flyout, cx| {
        let graph = &flyout.state.read(cx).snapshot.graph.graph;
        graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id()
    });
    let before = view.update(cx, |flyout, cx| {
        flyout
            .state
            .read(cx)
            .snapshot
            .graph
            .node(source)
            .unwrap()
            .mixer
            .gain
    });
    let expected = before * 10f64.powf(1. / 20.);
    // Hover the fader and wheel up one notch.
    let center = view.update(cx, |flyout, cx| {
        flyout.faders[&source].state.read(cx).bounds().center()
    });
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: center,
        delta: ScrollDelta::Lines(point(0., 1.)),
        ..Default::default()
    });
    poll_until(&view, cx, |snapshot| {
        snapshot
            .graph
            .node(source)
            .is_some_and(|node| (node.mixer.gain - expected).abs() < expected * 0.01)
    });
    // The commit path also wrote the stepped value into the slider state.
    view.update(cx, |flyout, cx| {
        let value = flyout.faders[&source].state.read(cx).value().end();
        let stepped = 1. - FaderScale::position(expected);
        assert!(
            (value - stepped).abs() < 0.001,
            "slider value {value} != stepped {stepped}"
        );
    });
    // Double click the track below the thumb (a plain click jumps there; the
    // second click restores unity).
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: center,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        position: center,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: center,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        position: center,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
    });
    poll_until(&view, cx, |snapshot| {
        // f32 round trips through the perceptual scale leave ~1e-7 slack.
        snapshot
            .graph
            .node(source)
            .is_some_and(|node| (node.mixer.gain - 1.).abs() < 1e-6)
    });
    handle.request_exit();
    runtime.join().unwrap();
}

#[test]
fn flyout_meter_layout_renders_one_centered_bar_for_mono_and_two_for_stereo() {
    use super::{
        METER_BAR_GAP, METER_BAR_WIDTH, METER_WIDTH, flyout_meter_count, flyout_meter_track,
    };
    let bounds = gpui_kit::Bounds::new(point(px(10.), px(20.)), size(px(METER_WIDTH), px(100.)));

    assert_eq!(flyout_meter_count(0), 1);
    assert_eq!(flyout_meter_count(1), 1);
    assert_eq!(flyout_meter_count(2), 2);
    assert_eq!(flyout_meter_count(8), 2);

    let mono = flyout_meter_track(bounds, 0, flyout_meter_count(1));
    assert!((f32::from(mono.size.width) - METER_BAR_WIDTH).abs() < 1e-4);
    assert!((f32::from(mono.center().x) - f32::from(bounds.center().x)).abs() < 1e-4);

    let left = flyout_meter_track(bounds, 0, flyout_meter_count(2));
    let right = flyout_meter_track(bounds, 1, flyout_meter_count(2));
    assert!((f32::from(left.left()) - f32::from(bounds.left())).abs() < 1e-4);
    assert!(
        (f32::from(right.left() - left.right()) - METER_BAR_GAP).abs() < 1e-4,
        "stereo bars keep the configured gap"
    );
    assert!((f32::from(right.right()) - f32::from(bounds.right())).abs() < 1e-4);
}

/// The tray's overlay scrollbar is mounted as a live sibling outside the
/// cached strip panel so wheel scrolling and scrollbar overlays stay
/// responsive when the strip row overflows a narrow flyout window.
#[gpui_kit::test]
fn tray_mixer_scrollbar_stays_live_outside_cached_panel(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut context = crate::service::ServiceContext::default();
    context.graph = crate::ui::shell::test_harness::chain_with_gain_pan();
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    // Add enough buses so the row reliably overflows the 280 px flyout width.
    view.update(cx, |flyout, cx| {
        flyout.state.update(cx, |state, _| {
            let mut context = crate::service::ServiceContext::default();
            for _ in 0..4 {
                context
                    .graph
                    .edit(crate::service::GraphEdit::AddNode {
                        kind: NodeKind::Bus,
                        channels: 2,
                    })
                    .expect("bus node");
            }
            state.snapshot = std::sync::Arc::new(crate::service::snapshot(&context));
        });
        cx.notify();
    });
    cx.simulate_resize(size(px(280.), px(FLYOUT_HEIGHT)));
    cx.update(|window, cx| {
        window.render_frame(cx);
        let scrollbar = window.find("scrollbar-tray-mixer-strips");
        assert!(scrollbar.visible(), "hoisted overlay scrollbar is mounted");
        let strips = window.find("tray-mixer-strips");
        assert!(
            scrollbar.bounds().bottom() <= strips.bounds().bottom() + px(1.),
            "scrollbar sits inside the strip viewport"
        );
    });
    handle.request_exit();
    runtime.join().unwrap();
}
