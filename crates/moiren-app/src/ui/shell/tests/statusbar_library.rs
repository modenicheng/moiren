use super::*;

#[gpui_kit::test]
fn statusbar_projects_plugin_scan_phases_and_links_to_settings(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{
        PluginScanId, PluginScanPhase, PluginScanProgress, PluginScanSnapshot, PluginScanSummary,
    };
    use crate::ui::presentation::plugins::scan_phase_text;

    let (view, cx, runtime) = test_shell(cx);
    let scan_id = Some(PluginScanId(1));
    let update_scan = |cx: &mut gpui_kit::VisualTestContext, scan| {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                let mut snapshot = (*state.snapshot).clone();
                snapshot.plugin_scan = scan;
                state.snapshot = std::sync::Arc::new(snapshot);
            });
            cx.notify();
        });
    };
    let item = "statusbar-plugin-scan";
    let counts = "statusbar-plugin-scan-counts";
    let track = "statusbar-plugin-scan-progress";
    let module = "statusbar-plugin-scan-module";
    cx.update(|window, cx| {
        window.resize(size(px(1024.), px(720.)));
        window.render_frame(cx);
        assert!(window.try_find(item).is_none());
    });

    update_scan(
        cx,
        PluginScanSnapshot {
            id: scan_id,
            phase: PluginScanPhase::Discovering,
            ..Default::default()
        },
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(item).label(),
            scan_phase_text(PluginScanPhase::Discovering).as_deref()
        );
        assert!(window.try_find(counts).is_none());
        assert!(window.try_find(track).is_none());
        assert!(window.try_find(module).is_none());
        let clock = window.find("statusbar-clock").bounds();
        let scan = window.find(item).bounds();
        assert!(scan.left() >= clock.right());
        assert!(scan.left() - clock.right() <= px(theme::SPACE_1));
    });

    let progress = Some(PluginScanProgress {
        total_files: 8,
        settled_files: 3,
        cache_hits: 2,
        current_module: Some("RX 10 De-click".into()),
    });
    update_scan(
        cx,
        PluginScanSnapshot {
            id: scan_id,
            phase: PluginScanPhase::Scanning,
            progress: progress.clone(),
            result: None,
        },
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(item).label(),
            scan_phase_text(PluginScanPhase::Scanning).as_deref()
        );
        assert_eq!(window.find(counts).label(), Some("3/8"));
        let track = window.find(track);
        assert!(track.visible());
        let current = window.find(module);
        assert_eq!(current.label(), Some("RX 10 De-click"));
        assert!(current.bounds().left() >= track.bounds().right());
        let bar = window.find("engine-statusbar").bounds();
        assert!(current.bounds().top() >= bar.top());
        assert!(current.bounds().bottom() <= bar.bottom());
        let fill_width = f32::from(
            window
                .find("statusbar-plugin-scan-fill")
                .bounds()
                .size
                .width,
        );
        let track_width = f32::from(track.bounds().size.width);
        assert!((fill_width / track_width - 0.375).abs() < 0.02);
        assert!(
            window.find(item).bounds().right() <= window.find("statusbar-xrun").bounds().left()
        );
        window.click(item, cx);
    });
    view.read_with(cx, |shell, _| {
        assert!(shell.presentation.workspace.is_settings());
        assert!(shell.settings.editor.section == pages::settings::Section::Plugins);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find(item).visible());
    });

    update_scan(
        cx,
        PluginScanSnapshot {
            id: scan_id,
            phase: PluginScanPhase::Idle,
            progress,
            result: Some(PluginScanSummary::Cancelled),
        },
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(item).is_none());
        assert!(window.try_find(counts).is_none());
        assert!(window.try_find(track).is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn statusbar_lists_its_items_and_opens_no_panel_at_rest(cx: &mut gpui_kit::TestAppContext) {
    // Reaching Running through the real driver needs live audio devices, so
    // the running-path projections are covered by the pure unit tests.
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        for id in [
            "statusbar-phase",
            "statusbar-clock",
            "statusbar-xrun",
            "statusbar-perf",
            "statusbar-buffer",
            "statusbar-format",
        ] {
            assert!(window.find(id).visible(), "{id} is on the bar while idle");
        }
        for panel in [
            "status-panel-engine",
            "status-panel-clock",
            "status-panel-xrun",
            "status-panel-perf",
            "status-panel-format",
        ] {
            assert!(
                window.try_find(panel).is_none(),
                "{panel} opens only on hover or click"
            );
        }
    });
    assert_eq!(
        view.read_with(cx, |shell, _| shell.chrome.status_popup),
        None
    );
    finish_service(runtime);
}

/// With no session running the bar's rate, buffer, and format readings are the
/// saved request, so the compact bar must say so instead of letting the same
/// digits read as measured values. (The measured branch needs a live device
/// observation; the source projection's own unit test covers the applied
/// state.)
#[gpui_kit::test]
fn statusbar_marks_saved_request_readings(cx: &mut gpui_kit::TestAppContext) {
    let (_view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        for id in ["statusbar-buffer", "statusbar-format"] {
            let item = window.find(id);
            let label = item.label().unwrap_or_default();
            assert!(
                label.contains("Requested"),
                "{id} must name its saved-request source: {label:?}"
            );
            assert!(
                !label.contains("Measured"),
                "{id} must not claim a measurement while idle: {label:?}"
            );
        }
    });
    finish_service(runtime);
}

/// The status bar's hover state machine: a cold hover opens after the
/// intent delay, a second item switches at once, resting on the panel keeps
/// it open past the close grace (the deferred panel's enter arrives before
/// the item's leave, so the arbitration must not depend on event order),
/// and leaving both closes after the grace.
#[gpui_kit::test]
fn hovering_status_items_opens_switches_holds_and_closes_their_panels(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    let open = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, _| shell.chrome.status_popup)
    };
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        window.hover("statusbar-phase", cx);
    });
    assert_eq!(open(cx), None, "a cold hover waits out the intent delay");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(open(cx), Some(StatusItem::Engine));
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("status-panel-engine").visible());
        window.hover("statusbar-format", cx);
    });
    assert_eq!(
        open(cx),
        Some(StatusItem::Format),
        "browsing to another item switches without a delay"
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("status-panel-engine").is_none());
        assert!(window.find("status-panel-format").visible());
        // The pointer travels up into the panel.
        window.hover("status-panel-format", cx);
    });
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(
        open(cx),
        Some(StatusItem::Format),
        "resting on the panel keeps it open"
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.hover("tab-graph", cx);
    });
    assert_eq!(
        open(cx),
        Some(StatusItem::Format),
        "the grace period has not elapsed yet"
    );
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(open(cx), None, "leaving both anchor and panel closes it");
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("status-panel-format").is_none());
    });
    finish_service(runtime);
}

/// Click is the touch path: it toggles the item's panel, and a press that
/// reaches the shell root (anything outside the items and panels) closes it.
#[gpui_kit::test]
fn clicking_a_status_item_toggles_its_panel_and_an_outside_press_closes_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::shell::status::StatusItem;
    use gpui_kit::{Modifiers, MouseButton};
    let (view, cx, runtime) = test_shell(cx);
    let open = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, _| shell.chrome.status_popup)
    };
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        window.click("statusbar-xrun", cx);
        window.render_frame(cx);
        assert!(window.find("status-panel-xrun").visible());
    });
    assert_eq!(open(cx), Some(StatusItem::Xrun));
    cx.update(|window, cx| {
        window.click("statusbar-xrun", cx);
        window.render_frame(cx);
        assert!(window.try_find("status-panel-xrun").is_none());
    });
    assert_eq!(open(cx), None, "a second click closes the panel");
    // Reopen, then press the bar's empty middle: no item claims it, so the
    // shell root's outside-press listener sees it.
    let outside = cx.update(|window, cx| {
        window.click("statusbar-xrun", cx);
        window.render_frame(cx);
        window.find("engine-statusbar").bounds().center()
    });
    assert_eq!(open(cx), Some(StatusItem::Xrun));
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
    assert_eq!(open(cx), None, "an outside press dismisses the panel");
    finish_service(runtime);
}

/// Every panel hangs above the bar by the shared popover gap and stays
/// inside the window, at the comfortable width and below the compact
/// breakpoint alike.
#[gpui_kit::test]
fn status_panels_hang_above_the_bar_inside_the_window(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    for (width, height) in [(1440.0, 900.0), (1024.0, 720.0)] {
        cx.simulate_resize(gpui_kit::size(px(width), px(height)));
        for item in [
            StatusItem::Engine,
            StatusItem::Clock,
            StatusItem::Xrun,
            StatusItem::Perf,
            StatusItem::Format,
        ] {
            view.update(cx, |shell, cx| {
                shell.chrome.status_popup = Some(item);
                cx.notify();
            });
            cx.update(|window, cx| {
                window.render_frame(cx);
                let bar = window.find("engine-statusbar").bounds();
                let panel = window.find(item.panel_id()).bounds();
                let gap = f32::from(bar.top() - panel.bottom());
                assert!(
                    (gap - theme::POPOVER_ANCHOR_GAP).abs() < 0.5,
                    "{item:?} hangs {gap}px above the bar at {width}x{height}"
                );
                assert!(
                    panel.left() >= px(0.) && panel.right() <= px(width) && panel.top() >= px(0.),
                    "{item:?} stays inside the {width}x{height} window: {panel:?}"
                );
            });
        }
    }
    finish_service(runtime);
}

/// The XRUN panel's reset is a control-side baseline move: history and the
/// headline count clear at once, with no service request behind it.
#[gpui_kit::test]
fn the_xrun_panel_reset_clears_the_statistics_window(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::monitoring::runtime::StreamCounters;
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    let node = moiren_core::graph::LogicalGraph::new()
        .create_node(moiren_core::graph::NodeKind::Sink, 2)
        .unwrap();
    let total = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, cx| shell.state.read(cx).runtime.xruns.total())
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let now = std::time::Instant::now();
            let counters = |xruns: u64| StreamCounters {
                node,
                xruns,
                native_xruns: 0,
                engine_blocks: xruns * 1_000,
            };
            state.runtime.xruns.ingest(1, &[counters(0)], now);
            state.runtime.xruns.ingest(1, &[counters(3)], now);
        });
        shell.chrome.status_popup = Some(StatusItem::Xrun);
        cx.notify();
    });
    assert_eq!(total(cx), 3);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        window.click("status-xrun-reset", cx);
    });
    assert_eq!(total(cx), 0, "reset clears the statistics window");
    finish_service(runtime);
}

#[gpui_kit::test]
fn engine_panel_offers_only_supported_actions(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::SessionPhase;
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    for (phase, available) in [
        (SessionPhase::Idle, true),
        (SessionPhase::Starting, false),
        (SessionPhase::Running, false),
        (SessionPhase::Failed, true),
    ] {
        view.update(cx, |shell, cx| {
            shell.chrome.status_popup = Some(StatusItem::Engine);
            shell.state.update(cx, |state, _| {
                std::sync::Arc::make_mut(&mut state.snapshot).phase = phase
            });
            cx.notify();
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.try_find("status-engine-toggle").is_some(),
                available,
                "{phase:?}"
            );
        });
    }
    finish_service(runtime);
}

/// Start from idle without a UI-side verdict on the graph.
#[gpui_kit::test]
fn the_engine_panel_button_dispatches_the_transport_toggle(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    view.update(cx, |shell, cx| {
        shell.chrome.status_popup = Some(StatusItem::Engine);
        cx.notify();
    });
    assert!(!view.read_with(cx, |shell, cx| shell.state.read(cx).pending_request));
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        window.click("status-engine-toggle", cx);
    });
    assert!(
        view.read_with(cx, |shell, cx| shell.state.read(cx).pending_request),
        "the click dispatched the start request"
    );
    finish_service(runtime);
}

/// The perf panel's reset is a UI-side baseline move: the over-budget
/// window and the CPU baselines clear at once, with no service request and
/// no RT counter touched (the next ingest only re-primes).
#[gpui_kit::test]
fn the_perf_panel_reset_clears_the_thread_baselines(cx: &mut gpui_kit::TestAppContext) {
    use crate::system::ThreadSample;
    use crate::ui::monitoring::runtime::RenderCounters;
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    // One live registry row so the panel has a master row to render.
    let master = moiren_threads::register_thread(
        "moiren-professional-master",
        moiren_threads::ThreadClass::Rt,
    );
    master.enter();
    let over_budget = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, _| {
            let threads = shell.chrome.perf.threads();
            threads
                .rows()
                .iter()
                .find(|row| row.name == "moiren-professional-master")
                .map(|row| row.over_budget)
                .unwrap_or_default()
        })
    };
    let feed = |shell: &mut crate::ui::shell::StudioShell,
                blocks: u64,
                over: u64,
                at: std::time::Instant| {
        shell.chrome.perf.ingest_threads(
            vec![ThreadSample {
                tid: master.thread_id(),
                kernel_100ns: 0,
                user_100ns: 0,
                create_time_100ns: 7,
            }],
            moiren_threads::snapshot(),
            Default::default(),
            Some((
                7,
                RenderCounters {
                    blocks,
                    busy_100ns: 0,
                    peak_block_100ns: 0,
                    over_budget: over,
                    native_callbacks: 0,
                },
            )),
            at,
            4.,
        );
    };
    view.update(cx, |shell, cx| {
        let now = std::time::Instant::now();
        feed(shell, 0, 0, now);
        feed(shell, 1_000, 3, now + std::time::Duration::from_secs(1));
        shell.chrome.status_popup = Some(StatusItem::Perf);
        cx.notify();
    });
    assert_eq!(over_budget(cx), 3, "the closed windows landed in the panel");
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        assert!(window.find("status-panel-perf").visible());
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        // The button hangs in the panel header (same wiring as the XRUN
        // reset, whose click is exercised end-to-end by
        // `the_xrun_panel_reset_clears_the_statistics_window`).
        assert!(window.find("status-perf-reset").bounds().size.width > px(0.));
    });
    // The handler's body, invoked directly: the headless fade makes pixel
    // hit-testing on a freshly-rendered panel flaky under parallel load.
    view.update(cx, |shell, cx| {
        shell.chrome.perf.reset_threads();
        cx.notify();
    });
    assert_eq!(over_budget(cx), 0, "reset cleared the window");
    // The next pair only re-primes: no burst from the pre-reset counters.
    view.update(cx, |shell, _| {
        feed(
            shell,
            2_000,
            3,
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        );
    });
    assert_eq!(over_budget(cx), 0, "the rebased pair counted nothing");
    finish_service(runtime);
}

#[gpui_kit::test]
fn expanded_library_bounds_its_scroll_area_and_scrolls_to_lower_templates(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions};
    cx.update(gpui_kit::init);
    let runtime = spawn_service();
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let page = cx.new(|_| super::PageCell::default());
    // Wide enough for the expanded sidebar, short enough that the template
    // list must scroll. Test windows open maximized by default, so the short
    // bounds have to be requested at open time.
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    gpui_kit::point(px(0.), px(0.)),
                    gpui_kit::size(px(1440.), px(480.)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let mut shell = super::StudioShell::new(state, window, cx, None);
                    shell.test_page = Some(page);
                    shell.preferences.path = None;
                    shell.autosave.path = None;
                    shell
                })
            },
        )
        .unwrap()
    });
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    super::settle_panels(&mut visual);
    let probe = cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("session-io-panel").visible(),
            "the expanded sidebar is mounted"
        );
        let panel = window.find("session-io-panel").bounds();
        let scroll = window.find("node-library-scroll").bounds();
        assert!(
            f32::from(scroll.size.height) < f32::from(panel.size.height),
            "the list is bounded by the panel, not by its own content"
        );
        assert!(
            f32::from(panel.size.height) <= 480.,
            "the panel cannot overflow the window height ({}px)",
            f32::from(panel.size.height)
        );
        assert!(
            !window.find("library-Recorder").visible(),
            "the last template starts below the fold"
        );
        window.scroll(
            "node-library-scroll",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-800.))),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.find("library-Recorder").visible(),
            "scrolling reaches the lower templates for dragging"
        );
    });
    assert!(probe.is_ok(), "the probe window stays open");
    finish_service(runtime);
}

/// Opening, holding and closing a status panel must not do more strip-panel
/// work than an idle rendered frame (design 17): the bar is a live sibling
/// of the pages, its open state rides no key, and the panel's fade runs on
/// the live surface. The panel opens and closes through seeded shell state
/// — the capture harness's pattern — because a pointer move itself dirties
/// strip paint (verified identical on origin/main). One rendered frame
/// rebuilds a few strips on the current build — the same on main — so the
/// invariant is pinned relative to that idle-frame floor, not against zero.
#[gpui_kit::test]
fn opening_a_status_panel_rebuilds_no_cached_page_panel(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::shell::status::StatusItem;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        window.click("tab-mixer", cx);
    });
    settle_panels(cx);
    let strips = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders)
    };
    // The idle-frame floor: one rendered frame's strip work with no panel.
    let before = strips(cx);
    cx.update(|window, cx| window.render_frame(cx));
    let floor = strips(cx) - before;
    // Open, hold over its fade, close: every step may only cost what an
    // idle frame costs, never a page-panel rebuild on top.
    view.update(cx, |shell, cx| {
        shell.chrome.status_popup = Some(StatusItem::Perf);
        cx.notify();
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("status-panel-perf").visible());
        // Frames while the panel is open, fade included: simulate_next_frame
        // pairs draw without the refresh that carries the idle noise.
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        assert!(window.find("status-panel-perf").visible());
    });
    let open = strips(cx);
    assert!(
        open - before <= 2 * floor,
        "an open, animating status panel must not exceed two idle frames of          strip work (open delta {} over floor {})",
        open - before,
        floor
    );
    view.update(cx, |shell, cx| shell.status_close(cx));
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("status-panel-perf").is_none());
    });
    let closed = strips(cx);
    assert!(
        closed - open <= floor,
        "closing the panel must not exceed one idle frame of strip work          (close delta {} over floor {})",
        closed - open,
        floor
    );
    finish_service(runtime);
}

/// The cumulative bounded-queue degradation rides the same fault channel:
/// a nonzero count mounts the status-bar summary, and clicking it opens the
/// graph-wide fault popover that lists the factual count rows.
#[gpui_kit::test]
fn statusbar_surfaces_cumulative_queue_degradation(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("statusbar-faults").is_none(),
            "zero counts wear no summary"
        );
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            snapshot.control.dropped_parameters = 2;
            snapshot.control.rejected_requests = 1;
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        assert!(
            window.try_find("statusbar-faults").is_some(),
            "the degradation summary mounts the status bar"
        );
    });
    cx.update(|window, cx| {
        window.click("statusbar-faults", cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        view.read_with(cx, |shell, _| shell
            .chrome
            .fault_popover
            .is_some_and(|popover| popover.node.is_none())),
        "the summary click opens the graph-wide fault popover"
    );
    cx.update(|window, _| {
        assert!(window.try_find("fault-popover").is_some());
    });
    finish_service(runtime);
}

/// The status bar's error summary is the unlocated errors' only surface
/// since the error strip: absent while clean, a located fault never mounts
/// it (that fault belongs to its own strip/card), a dispatch failure alone
/// — written synchronously with no publish behind it, the regression the
/// old error-strip key carried — mounts it, and clicking opens the
/// graph-wide fault popover.
#[gpui_kit::test]
fn statusbar_summarizes_unlocated_errors_and_opens_the_fault_popover(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{GraphFault, GraphSubject};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("statusbar-faults").is_none(),
            "a clean session wears no summary"
        );
    });

    // A located fault goes to its node, never to the status bar.
    let target = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            graph.faults.push(GraphFault {
                subject: GraphSubject::Node(target),
                cause: "The input source configuration is invalid".into(),
                hint: None,
            });
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        assert!(
            window.try_find("statusbar-faults").is_none(),
            "a located fault must not surface on the status bar"
        );
    });

    // A graph-wide fault does.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            graph.faults.push(GraphFault {
                subject: GraphSubject::Graph,
                cause: "Resumed without one node because its device is offline".into(),
                hint: None,
            });
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        assert!(window.try_find("statusbar-faults").is_some());
    });

    // A dispatch failure with no publish behind it must mount the summary
    // on its own notification.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch_error = Some(crate::ui::state::UiFailure::Dispatch(
                crate::service::DispatchError::InvalidConfig,
            ));
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        assert!(
            window.try_find("statusbar-faults").is_some(),
            "dispatch_error alone must surface the summary"
        );
    });

    // The click opens the graph-wide fault popover.
    cx.update(|window, cx| {
        window.click("statusbar-faults", cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        view.read_with(cx, |shell, _| shell
            .chrome
            .fault_popover
            .is_some_and(|popover| popover.node.is_none())),
        "the summary click opens the graph-wide fault popover"
    );
    cx.update(|window, _| {
        assert!(window.try_find("fault-popover").is_some());
    });
    finish_service(runtime);
}

/// At the 940 px minimum window width, simultaneous left-hand status items
/// (long master clock name, fault summary, autosave error and active plugin
/// scan) must yield cleanly so the right readout group keeps its right margin
/// and an opened status panel is not clipped by the bar.
#[gpui_kit::test]
fn statusbar_keeps_right_margin_at_940px_floor(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{
        GraphFault, GraphSubject, PluginScanId, PluginScanPhase, PluginScanProgress,
        PluginScanSnapshot,
    };
    use crate::ui::shell::status::StatusItem;

    let (view, cx, runtime) = test_shell(cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let mut snapshot = (*state.snapshot).clone();
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            if let Some(sink) = graph.nodes.iter_mut().find(|node| {
                graph
                    .graph
                    .get_node(node.id)
                    .is_ok_and(|raw| raw.kind() == moiren_core::graph::NodeKind::Sink)
            }) {
                sink.label = "Studio Reference Monitor Array Long Name".into();
            }
            graph.faults.push(GraphFault {
                subject: GraphSubject::Graph,
                cause: "Resumed without one node because its device is offline".into(),
                hint: None,
            });
            snapshot.plugin_scan = PluginScanSnapshot {
                id: Some(PluginScanId(1)),
                phase: PluginScanPhase::Scanning,
                progress: Some(PluginScanProgress {
                    total_files: 12,
                    settled_files: 4,
                    cache_hits: 1,
                    current_module: Some("Super Long Audio Plugin Bundle Name.vst3".into()),
                }),
                result: None,
            };
            state.snapshot = std::sync::Arc::new(snapshot);
        });
        shell.project_io.message =
            Some(crate::ui::shell::project::ProjectMessage::AutoSaveFailed {
                cause: "disk full".into(),
            });
        cx.notify();
    });
    cx.simulate_resize(size(px(theme::WINDOW_MIN_WIDTH), px(600.)));
    cx.update(|window, cx| {
        window.render_frame(cx);
        let bar = window.find("engine-statusbar").bounds();
        let format = window.find("statusbar-format").bounds();
        assert!(
            format.right() <= bar.right() - px(theme::SPACE_2) + px(0.5),
            "rightmost status readout ({:?}) must preserve right margin inside bar ({:?})",
            format.right(),
            bar.right()
        );
        let xrun = window.find("statusbar-xrun").bounds();
        let scan = window.find("statusbar-plugin-scan").bounds();
        assert!(
            scan.right() <= xrun.left() + px(0.5),
            "left status group ({:?}) must not overlap right readouts ({:?})",
            scan.right(),
            xrun.left()
        );
    });
    view.update(cx, |shell, cx| {
        shell.chrome.status_popup = Some(StatusItem::Clock);
        cx.notify();
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let panel = window.find(StatusItem::Clock.panel_id());
        assert!(panel.visible(), "hover panel stays unclipped above the bar");
        assert!(panel.bounds().top() >= px(0.));
    });
    finish_service(runtime);
}
