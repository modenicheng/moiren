use super::*;

#[gpui_kit::test]
fn mixer_controls_target_selected_nodes_and_restore_layout(cx: &mut TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (source, gain, sink) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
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
    cx.update(|window, cx| {
        let mute = SharedString::from(format!("strip-mute-{source:?}"));
        assert_eq!(window.find(mute.clone()).checked(), Some(false));
        window.click(mute, cx);
    });
    poll(&view, cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .find(SharedString::from(format!("strip-mute-{source:?}")))
                .checked(),
            Some(true)
        );
        let mode = SharedString::from(format!("strip-mode-{gain:?}"));
        assert_eq!(window.find(mode.clone()).checked(), None);
        window.click(mode, cx);
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert!(graph.node(source).unwrap().mixer.muted);
        assert!(!graph.node(gain).unwrap().mixer.muted);
        assert_eq!(graph.node(gain).unwrap().mixer.channel_mode, 1);
        assert_eq!(graph.node(source).unwrap().mixer.channel_mode, 0);
        assert_eq!(graph.active_revision, None);
        reorder(&mut shell.mixer.presentation.order, gain, source);
        let document = shell.project_document(cx).unwrap();
        shell.mixer.presentation.order.clear();
        shell.apply_project_presentation(&document, cx).unwrap();
        assert_eq!(shell.mixer.presentation.order[0], gain);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let dock = window.find("mixer-dock").bounds();
        assert!(
            dock.contains(
                &window
                    .find(SharedString::from(format!("strip-header-{sink:?}")))
                    .bounds()
                    .center()
            )
        );
        let output = window
            .find(SharedString::from(format!("strip-{sink:?}")))
            .bounds();
        assert!((f32::from(output.right() - dock.right())).abs() <= 1.);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_header_drag_reorders_channels(cx: &mut TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let order = view.update(cx, |shell, _| shell.mixer.presentation.order.clone());
    let origin = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("strip-header-{:?}", order[1])))
            .bounds()
            .center()
    });
    let target = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("strip-header-{:?}", order[0])))
            .bounds()
            .center()
    });
    cx.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        origin + point(px(12.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.mixer.presentation.order[0], order[1],
            "mixer strip order must update live during drag before mouse_up"
        );
    });
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        assert_eq!(shell.mixer.presentation.order[0], order[1])
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_blank_click_and_escape_clear_selection(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));

    let first = view.read_with(cx, |shell, _| shell.mixer.presentation.order[0]);
    let header_id = SharedString::from(format!("strip-header-{first:?}"));

    // Click strip header to select node, then click empty area of mixer-strips to clear.
    cx.update(|window, cx| window.click(header_id.clone(), cx));
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(first));
    });
    let blank_point = cx.update(|window, _| {
        let strips = window.find("mixer-strips").bounds();
        point(
            strips.origin.x + strips.size.width - px(20.),
            strips.origin.y + strips.size.height - px(20.),
        )
    });
    cx.simulate_mouse_down(blank_point, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(blank_point, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.selection.has_any(),
            "clicking empty space in mixer must clear selection"
        );
    });

    // Select again, then press Escape to clear.
    cx.update(|window, cx| window.click(header_id, cx));
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(first));
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.selection.has_any(),
            "pressing Escape in mixer must clear selection"
        );
    });

    finish_service(runtime);
}

/// The Bus & output dock's divider is a live resize handle: dragging it moves
/// the divider under the cursor (the pane hugs the strip row's right edge),
/// the width clamps to one strip at the narrow end and the pane's 55% cap at
/// the wide end with no dead zone, and the docked strips stay flush against
/// the pane's right edge.
#[gpui_kit::test]
fn mixer_dock_divider_drag_resizes_the_dock(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // The inspector's closing spring keeps the strip row's right edge moving
    // for a while; the divider's geometry must be measured against the
    // settled row or the drag lands on stale coordinates.
    crate::ui::shell::test_harness::settle_panels(cx);
    let dock_width = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("mixer-dock").bounds().size.width)
    };
    assert!(
        (f32::from(dock_width(cx)) - 360.).abs() < 0.5,
        "the dock starts at the default width"
    );
    let drag_divider_to = |cx: &mut VisualTestContext, x: Pixels| {
        let divider = cx.update(|window, _| window.find("mixer-dock-resize").bounds().center());
        // The platform drag gesture arms only after a visible move, so step
        // off the press point first and render the frame the drag owns.
        cx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            divider + point(px(-12.), px(0.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| window.render_frame(cx));
        let target = point(x, divider.y);
        cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
        cx.update(|window, cx| window.render_frame(cx));
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.render_frame(cx));
    };
    // 100px left of the default divider: the pane grows by exactly the drag.
    // The target rides the border itself, not the grab handle's left edge
    // (which reaches 3px past it), so the arithmetic stays in whole strips.
    let divider_x = cx.update(|window, _| window.find("mixer-dock").bounds().left());
    drag_divider_to(cx, divider_x - px(100.));
    view.update(cx, |shell, _| {
        assert!(
            (shell.mixer.presentation.dock_width - 460.).abs() < 0.5,
            "got {}",
            shell.mixer.presentation.dock_width
        );
    });
    let sink = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id()
    });
    let (dock, output) = cx.update(|window, _| {
        (
            window.find("mixer-dock").bounds(),
            window
                .find(SharedString::from(format!("strip-{sink:?}")))
                .bounds(),
        )
    });
    assert!((f32::from(dock.size.width) - 460.).abs() < 0.5);
    assert!(
        (f32::from(output.right() - dock.right())).abs() <= 1.,
        "the docked strip must stay flush with the resized pane"
    );
    // Hard against the right edge asks for a near-zero dock; the floor keeps
    // one full strip.
    drag_divider_to(cx, dock.right() - px(10.));
    view.update(cx, |shell, _| {
        assert!(
            (shell.mixer.presentation.dock_width - 160.).abs() < 0.5,
            "the one-strip floor must hold, got {}",
            shell.mixer.presentation.dock_width
        );
    });
    assert!(
        (f32::from(dock_width(cx)) - 160.).abs() < 0.5,
        "the laid-out dock must honor the floor"
    );
    // Hard against the left edge asks for the whole row; the 55% cap holds
    // and the divider still tracks the pointer at the clamp.
    drag_divider_to(cx, px(2.));
    let dock = cx.update(|window, _| window.find("mixer-dock").bounds());
    view.update(cx, |shell, _| {
        let clamped = shell.mixer.presentation.dock_width;
        assert!(
            clamped > 460. && clamped < 1600.,
            "the cap must engage inside the requested span, got {clamped}"
        );
        assert!(
            (f32::from(dock.size.width) - clamped).abs() < 0.5,
            "the pane renders the clamped width {clamped}, not {}",
            f32::from(dock.size.width)
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn compact_mixer_keeps_send_controls_and_fixed_width_meters_unclipped(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1024.), px(720.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    cx.update(|window, cx| {
        // The I/O block is density-independent by design: compact or not,
        // every strip carries the same expanded height.
        let io = window
            .find(SharedString::from(format!("io-{id:?}")))
            .bounds();
        assert_eq!(io.size.height, px(IO_EXPANDED_H));
        let strip = window
            .find(SharedString::from(format!("strip-{id:?}")))
            .bounds();
        let color_bar = window
            .find(SharedString::from(format!("strip-color-{id:?}")))
            .bounds();
        assert!((f32::from(color_bar.left() - strip.left())).abs() <= 1.);
        assert!((f32::from(color_bar.right() - strip.right())).abs() <= 1.);
        let levels = window
            .find(SharedString::from(format!("strip-levels-{id:?}")))
            .bounds();
        let unity = window
            .find(SharedString::from(format!("strip-unity-{id:?}")))
            .bounds();
        let fader = view.read(cx).mixer.presentation.faders[&id]
            .state
            .read(cx)
            .bounds();
        assert!(
            (f32::from(unity.top() - (fader.top() + fader.size.height * 0.24))).abs() <= 1.,
            "0 dB reference must align with the fader's unity gain position"
        );
        assert!(levels.size.width <= strip.size.width);
        assert!(levels.bottom() <= strip.bottom());
        let readout = window
            .find(SharedString::from(format!("strip-readout-{id:?}")))
            .bounds();
        assert!(readout.bottom() <= levels.top());
        assert!(io.bottom() <= levels.top());
        assert!(strip.bottom() <= px(720.));
        let footer = window
            .find(SharedString::from(format!("strip-header-{id:?}")))
            .bounds();
        assert!(footer.top() >= levels.bottom());
        let meter_readout = window
            .find(SharedString::from(format!("meter-readout-{id:?}")))
            .bounds();
        assert!(
            meter_readout.bottom() <= footer.top(),
            "peak readout must stay above the channel identity"
        );
    });
    let edges = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .edges()
            .iter()
            .filter(|edge| edge.src() == id)
            .map(|edge| edge.id())
            .collect::<Vec<_>>()
    });
    cx.update(|window, _| {
        let strip = window
            .find(SharedString::from(format!("strip-{id:?}")))
            .bounds();
        for edge in edges {
            let tap = window
                .find(SharedString::from(format!("send-pre-{edge:?}")))
                .bounds();
            assert!(
                tap.right() <= strip.right() - px(6.),
                "tap escaped the fixed strip width"
            );
        }
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::AddNode {
                    kind: NodeKind::Gain,
                    channels: 16,
                },
            ));
        });
    });
    poll(&view, cx);
    let surround = view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.nodes.last().unwrap().id;
        let first = shell.mixer.presentation.order[0];
        reorder(&mut shell.mixer.presentation.order, id, first);
        cx.notify();
        id
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let strip = window
            .find(SharedString::from(format!("strip-{surround:?}")))
            .bounds();
        let meter = window
            .find(SharedString::from(format!("meter-reset-{surround:?}")))
            .bounds();
        assert!(meter.left() >= strip.left());
        assert!(
            meter.right() <= strip.right(),
            "actual multichannel bars overflowed the narrow strip"
        );
    });
    finish_service(runtime);
}

/// Docked strips scroll with the dock pane: their cached paint keys on the
/// dock's own offset, so a dock scroll moves them instead of freezing the
/// old coordinates (the dock container never tracked a handle before).
#[gpui_kit::test]
fn docked_strips_follow_the_dock_scroll(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        // Narrow the pane below one strip so the dock overflows.
        shell.mixer.presentation.dock_width = 100.;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // The inspector's closing spring slides the whole row while it settles;
    // let it finish or the strip's absolute x drifts between measurements.
    settle_panels(cx);
    let sink = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id()
    });
    let before = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("strip-{sink:?}")))
            .bounds()
    });
    view.update(cx, |shell, cx| {
        shell.mixer.dock_scroll.set_offset(point(px(-60.), px(0.)));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let after = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("strip-{sink:?}")))
            .bounds()
    });
    assert_eq!(
        after.origin.x,
        before.origin.x - px(60.),
        "the docked strip must follow the dock pane's scroll"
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

/// Hover feeds the meter frame's fault banner through the shell's
/// `hovered_strip`, never a panel key: hovering a strip tracks it, leaving
/// The strip's cached body must fill the strip instead of hugging its
/// content: the levels row takes every pixel the routing sections leave
/// over and the title stays pinned to the strip's bottom edge. Regression
/// guard for the cached body's root sizing — a cached view lays its content
/// out as a layout root where `flex_1` has no parent to grow against, so
/// the body's root must claim definite extents (see `strip_body`).
#[gpui_kit::test]
fn mixer_strip_body_fills_the_strip_and_pins_the_title_to_its_bottom(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    cx.update(|window, _| {
        let strip = window
            .find(SharedString::from(format!("strip-{id:?}")))
            .bounds();
        let levels = window
            .find(SharedString::from(format!("strip-levels-{id:?}")))
            .bounds();
        let header = window
            .find(SharedString::from(format!("strip-header-{id:?}")))
            .bounds();
        let track = window
            .find(SharedString::from(format!("balance-track-{id:?}")))
            .bounds();
        let inputs = window
            .find(SharedString::from(format!("io-{id:?}")))
            .bounds();
        // The title rides the strip's bottom border; the levels row owns
        // everything between it and the fixed control stack.
        assert!(
            (f32::from(header.bottom() - strip.bottom())).abs() <= 1.,
            "title must stay pinned to the strip bottom (header {header:?}, strip {strip:?})",
        );
        assert!(
            f32::from(levels.size.height) > f32::from(strip.size.height) * 0.4,
            "levels row must adapt to the leftover height (levels {levels:?}, strip {strip:?})",
        );
        assert!((f32::from(levels.bottom() + px(32.) - header.top())).abs() <= 1.);
        // The body fills the width too: the centered balance track spans the
        // strip's inner width instead of hugging its content.
        assert!(
            (f32::from(track.size.width - (strip.size.width - px(18.)))).abs() <= 2.,
            "balance track must span the strip's inner width (track {track:?}, strip {strip:?})",
        );
        assert!(
            inputs.bottom() <= track.top(),
            "the I/O block ends where the balance track begins"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_strip_hover_tracks_the_strip_for_the_fault_banner(cx: &mut TestAppContext) {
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
    cx.update(|window, cx| {
        window.hover(SharedString::from(format!("strip-{target:?}")), cx);
    });
    assert_eq!(
        view.read_with(cx, |shell, _| shell.mixer.hovered_strip),
        Some(target),
        "hovering the strip must track it for the banner"
    );
    // The hover-driven notify rides the cached path: on the next cached
    // frames no strip panel may rebuild — hover lives outside every key.
    // (window.hover itself refreshes the whole window, so the baseline
    // sits after it, measuring the cached frames alone.)
    cx.update(|window, cx| {
        window.hover("engine-statusbar", cx);
    });
    assert_eq!(
        view.read_with(cx, |shell, _| shell.mixer.hovered_strip),
        None
    );
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    assert_eq!(
        after - before,
        0,
        "a hover change must never rebuild a strip panel"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn compact_mixer_dock_clamps_to_docked_strip_width(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1024.), px(720.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        shell.chrome.compact = true;
        shell.mixer.presentation.dock_width = 360.;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let dock_count = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| matches!(node.kind(), NodeKind::Bus | NodeKind::Sink))
            .count()
            .max(1)
    });
    let expected =
        (dock_count as f32 * crate::ui::shell::mixer::MixerPresentation::STRIP_WIDTH).min(360.);
    let width = cx.update(|window, _| f32::from(window.find("mixer-dock").bounds().size.width));
    assert!(
        (width - expected).abs() < 0.5,
        "compact dock width {width} must clamp to {expected} for {dock_count} docked strip(s)"
    );
    finish_service(runtime);
}

// --- The reworked I/O block --------------------------------------------------
