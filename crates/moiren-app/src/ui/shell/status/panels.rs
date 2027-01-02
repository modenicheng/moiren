//! The status bar's five panel bodies. Each is a pure projection of the
//! shell state at render time: the bar re-renders every drawn frame, so
//! nothing here is cached and the live readouts (process rows, CPU history,
//! XRUN strip) simply read the models. Painting shares the two canvas
//! helpers with the pages' plots; colors stay on the theme's status tokens.

use std::time::{Duration, Instant};

use moiren_i18n::t;

use super::*;
use crate::ui::monitoring::perf::ThreadRow;
use crate::ui::widgets::overlay_scrollbar::{notify_owner, scroll_region};
use gpui_kit::base::ScrollbarAxis;
use moiren_threads::ThreadClass;

/// One second of one-minute history per point.
const HISTORY_LEN: usize = crate::ui::monitoring::perf::HISTORY_LEN;
const STRIP_HEIGHT: f32 = 16.;
const MARK_WIDTH: f32 = 2.;
/// The XRUN strip's window: now sits at its right edge.
const STRIP_WINDOW: Duration = Duration::from_secs(60);

fn panel_width(item: StatusItem) -> f32 {
    match item {
        StatusItem::Engine => 280.,
        StatusItem::Clock => 320.,
        StatusItem::Xrun => 300.,
        StatusItem::Perf => 384.,
        StatusItem::Format => 320.,
    }
}

/// The open panel for `item`, hung above the bar and fading in. Left-side
/// items align their panel's left edge with their own; right-side items
/// align right, so the panels never lean past the window edge.
pub(super) fn panel(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    item: StatusItem,
) -> AnyElement {
    let this = cx.entity();
    let right = matches!(
        item,
        StatusItem::Xrun | StatusItem::Perf | StatusItem::Format
    );
    let body = match item {
        StatusItem::Engine => engine(shell, cx),
        StatusItem::Clock => clock(shell, cx),
        StatusItem::Xrun => xrun(shell, cx),
        StatusItem::Perf => perf(shell, cx),
        StatusItem::Format => format(shell, cx),
    };
    // The face is the kit's panel popover (p12 gap8 r6, strong edge over the
    // overlay surface). The positioned element around it keeps the id tests
    // address, the occlusion, the hover that feeds the 150/220 ms state
    // machine and the fade; only the shell geometry moved into the kit.
    let content = div()
        .id(item.panel_id())
        .absolute()
        .bottom(px(theme::STATUSBAR_HEIGHT + theme::POPOVER_ANCHOR_GAP))
        .map(|panel| {
            if right {
                panel.right_0()
            } else {
                panel.left_0()
            }
        })
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::fg::SECONDARY)
        // What the panel covers belongs to the panel: no hover or press
        // reaches the page underneath.
        .occlude()
        .on_hover(move |hovered, _, cx| {
            this.update(cx, |shell, cx| shell.status_panel_hover(*hovered, cx))
        })
        .child(
            PopoverSurface::panel("status-panel-surface")
                .width(panel_width(item))
                .children(body),
        )
        .gpui_test_observe();
    deferred(
        content.with_animation(item.fade_id(), Animation::new(FADE_IN), |panel, delta| {
            panel.opacity(delta)
        }),
    )
    .with_priority(1)
    .into_any_element()
}

// --- Shared pieces ----------------------------------------------------------

/// A panel header: title, optional hint, spacer, optional trailing control.
fn header(
    title: impl Into<SharedString>,
    sub: Option<SharedString>,
    trailing: Option<AnyElement>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .flex_none()
                .text_role(theme::TextRole::LabelStrong)
                .text_color(theme::fg::PRIMARY)
                .child(title.into()),
        )
        .when_some(sub, |row, sub| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::TEXT_CAPTION))
                    .text_color(theme::fg::MUTED)
                    .child(sub),
            )
        })
        .child(div().flex_1())
        .when_some(trailing, |row, trailing| row.child(trailing))
        .into_any_element()
}

/// A key-value readout row.
fn kv(key: impl Into<SharedString>, value: impl Into<SharedString>) -> AnyElement {
    div()
        .flex()
        .justify_between()
        .gap(px(theme::SPACE_3))
        .child(
            div()
                .flex_none()
                .text_color(theme::fg::MUTED)
                .child(key.into()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::fg::PRIMARY)
                .child(value.into()),
        )
        .into_any_element()
}

/// A hairline separating the readouts from the chart.
fn divider() -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .h(px(theme::HAIRLINE_W))
        .bg(theme::border::HAIRLINE)
        .into_any_element()
}

fn note(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_color(theme::fg::MUTED)
        .child(text.into())
        .into_any_element()
}

// --- Audio engine -----------------------------------------------------------

fn engine(shell: &StudioShell, cx: &Context<StudioShell>) -> Vec<AnyElement> {
    let this = cx.entity();
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let phase = snapshot.phase;
    let (color, description, description_color) = match phase {
        SessionPhase::Running => (
            theme::status::SUCCESS,
            t!("Realtime thread is running").into_owned(),
            theme::fg::SECONDARY,
        ),
        SessionPhase::Starting => (
            theme::fg::MUTED,
            t!("Opening audio devices…").into_owned(),
            theme::fg::SECONDARY,
        ),
        SessionPhase::Stopping => (
            theme::fg::MUTED,
            t!("Releasing audio devices…").into_owned(),
            theme::fg::SECONDARY,
        ),
        SessionPhase::Failed if snapshot.waiting => (
            theme::state::PENDING,
            t!("Waiting for audio devices to return").into_owned(),
            theme::fg::SECONDARY,
        ),
        SessionPhase::Failed => (
            theme::status::DANGER,
            snapshot
                .error
                .as_ref()
                .map(|error| t!(error.as_str()).into_owned())
                .unwrap_or_else(|| t!("The audio engine stopped with an error").into_owned()),
            theme::status::DANGER,
        ),
        // Start is start-by-graph (design 23 §4.2): the panel makes no
        // UI-side claim about the graph's readiness — the service is the one
        // place that validates, and its verdict lands on the nodes the
        // faults name.
        SessionPhase::Idle => (
            theme::state::PENDING,
            t!("Engine is idle").into_owned(),
            theme::fg::SECONDARY,
        ),
        SessionPhase::Exiting | SessionPhase::Exited => (
            theme::fg::MUTED,
            t!("Shutting down").into_owned(),
            theme::fg::SECONDARY,
        ),
    };
    let mut rows = vec![
        header(
            t!("Audio engine"),
            None,
            Some(badge(presentation::phase_text(snapshot), color).into_any_element()),
        ),
        div()
            .text_color(description_color)
            .child(description)
            .into_any_element(),
    ];
    // The always-on session has no Stop request. Only offer the actions
    // supported by the transport, leaving graph validation to the service.
    let label = match phase {
        SessionPhase::Idle => t!("Start engine"),
        SessionPhase::Failed => t!("Restart engine"),
        _ => return rows,
    };
    rows.push(
        div()
            .flex()
            .child(
                ActionButton::new("status-engine-toggle", label)
                    .variant(ButtonVariant::Primary)
                    .size(ControlSize::Small)
                    .icon(ActionIcon::Play)
                    .disabled(state.pending_request)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.state.update(cx, |state, _| state.toggle_transport());
                            cx.notify();
                        })
                    }),
            )
            .into_any_element(),
    );
    rows
}

// --- Master clock -----------------------------------------------------------

fn clock(shell: &StudioShell, cx: &Context<StudioShell>) -> Vec<AnyElement> {
    let snapshot = &shell.state.read(cx).snapshot;
    let mut rows = vec![header(
        t!("Master clock"),
        Some(
            t!("Sample clock source of the whole graph")
                .into_owned()
                .into(),
        ),
        None,
    )];
    let streams = presentation::output_streams(snapshot);
    if !streams.is_empty() {
        for stream in &streams {
            let detail = format!(
                "{} / {}",
                presentation::format_short_text(
                    stream.sample_rate,
                    Some(t!(stream.format.title()).into_owned().into()),
                ),
                presentation::buffer_text(stream.buffer_frames, stream.sample_rate),
            );
            rows.push(clock_row(
                if stream.master {
                    t!("Master output")
                } else {
                    t!("Follower output")
                },
                if stream.master {
                    theme::signal::INPUT
                } else {
                    theme::fg::MUTED
                },
                super::sink_device_name(snapshot, stream.node).unwrap_or_else(|| "—".into()),
                Some(detail.into()),
            ));
        }
        if !streams.iter().any(|stream| stream.master) {
            rows.push(note(t!("Engine realtime clock; no hardware master")));
        }
        return rows;
    }
    // No stream is observed: the graph's own policy names the master. While
    // a session is active the first observation is merely still on its way
    // (they refresh once a second), so only an idle graph speaks of the
    // next start.
    let active = matches!(
        snapshot.phase,
        SessionPhase::Starting | SessionPhase::Running | SessionPhase::Stopping
    );
    let graph = &snapshot.graph;
    match crate::service::clock_master(&graph.graph, &graph.nodes, &graph.exports) {
        Some(node) => rows.push(clock_row(
            t!("Master output"),
            theme::signal::INPUT,
            super::sink_device_name(snapshot, node).unwrap_or_else(|| "—".into()),
            (!active).then(|| t!("Takes effect at the next start").into_owned().into()),
        )),
        // No physical master — virtual outputs, capture-only, or an empty
        // graph: the engine's own realtime clock paces the timeline.
        None => rows.push(note(t!("Engine realtime clock; no hardware master"))),
    }
    rows
}

fn clock_row(
    role: impl Into<SharedString>,
    color: Hsla,
    name: String,
    detail: Option<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_0_5))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(badge(role, color))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::fg::PRIMARY)
                        .child(name),
                ),
        )
        .when_some(detail, |row, detail| {
            row.child(
                div()
                    .text_size(px(theme::TEXT_CAPTION))
                    .text_color(theme::fg::MUTED)
                    .child(detail),
            )
        })
        .into_any_element()
}

// --- XRUN statistics --------------------------------------------------------

fn xrun(shell: &StudioShell, cx: &Context<StudioShell>) -> Vec<AnyElement> {
    let this = cx.entity();
    let stats = &shell.state.read(cx).runtime.xruns;
    let now = Instant::now();
    let ages: Vec<f32> = stats
        .events()
        .iter()
        .filter_map(|(when, _)| {
            let age = now.duration_since(*when);
            (age <= STRIP_WINDOW).then_some(age.as_secs_f32())
        })
        .collect();
    let total_text = match super::xrun_window_total(stats) {
        None => "—".to_string(),
        Some(0) => "0".to_string(),
        Some(total) => match stats.percent() {
            Some(percent) => t!(
                "%{count} events (%{percent})",
                count = total,
                percent = presentation::percent_text(f64::from(percent))
            )
            .into_owned(),
            None => format!("{total}"),
        },
    };
    let last = stats
        .last_event()
        .map(|when| presentation::ago_text(now.duration_since(when)))
        .unwrap_or_else(|| "—".into());
    let longest = stats
        .started_at()
        .map(|_| presentation::span_text(stats.longest_clean(now)))
        .unwrap_or_else(|| "—".into());
    vec![
        header(
            t!("XRUN statistics"),
            Some(t!("Events in the last 60 s").into_owned().into()),
            Some(
                ActionButton::new("status-xrun-reset", t!("Reset"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell
                                .state
                                .update(cx, |state, _| state.runtime.xruns.reset(Instant::now()));
                            cx.notify();
                        })
                    })
                    .into_any_element(),
            ),
        ),
        xrun_strip(ages),
        kv(t!("Total XRUNs"), total_text),
        kv(t!("Last event"), last),
        kv(t!("Longest clean run"), longest),
    ]
}

/// The 60-second event strip: one tick per shortfall, newest at the right
/// edge. XRUNs are discrete events, so the strip shows their clustering and
/// the time since the last one — a line chart of a counter would show
/// neither.
fn xrun_strip(ages: Vec<f32>) -> AnyElement {
    let empty = ages.is_empty();
    div()
        .relative()
        .w_full()
        .h(px(STRIP_HEIGHT))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    // The axis sits along the bottom edge.
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left(), bounds.bottom() - px(theme::HAIRLINE_W)),
                            size(bounds.size.width, px(theme::HAIRLINE_W)),
                        ),
                        theme::border::DEFAULT,
                    ));
                    let width = f32::from(bounds.size.width);
                    for age in &ages {
                        let x = ((1. - age / STRIP_WINDOW.as_secs_f32()) * width)
                            .clamp(0., width - MARK_WIDTH);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.left() + px(x), bounds.top() + px(1.)),
                                size(px(MARK_WIDTH), bounds.size.height - px(3.)),
                            ),
                            theme::status::WARNING,
                        ));
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .when(empty, |strip| {
            strip.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(theme::TEXT_CAPTION))
                    .text_color(theme::fg::MUTED)
                    .child(t!("No events in the last 60 s")),
            )
        })
        .into_any_element()
}

// --- Performance ------------------------------------------------------------

/// Telemetry chart height inside the performance panel.
const PERF_CHART_HEIGHT: f32 = 76.;
/// Max height of the scrollable per-thread table inside the performance panel.
const PERF_LIST_MAX_HEIGHT: f32 = 240.;
/// Inline micro-bar width inside each thread row.
const UTIL_BAR_W: f32 = 28.;
/// Right-aligned CPU% column width.
const PERF_CPU_COLUMN: f32 = 42.;

fn chart_ceiling(peak: f32) -> f32 {
    let target = (peak * 1.25).max(10.);
    if target <= 10. {
        10.
    } else if target <= 25. {
        25.
    } else if target <= 50. {
        50.
    } else {
        100.
    }
}

fn perf_kpi(
    label_text: impl Into<SharedString>,
    value: impl Into<SharedString>,
    accent: Hsla,
    sub: impl Into<SharedString>,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(theme::SPACE_2))
        .py(px(6.))
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::surface::CANVAS)
        .border_1()
        .border_color(theme::border::HAIRLINE)
        .child(
            div()
                .truncate()
                .text_role(theme::TextRole::Label)
                .text_color(theme::fg::MUTED)
                .child(label_text.into()),
        )
        .child(
            div()
                .truncate()
                .text_role(theme::TextRole::MetricSm)
                .text_color(accent)
                .child(value.into()),
        )
        .child(
            div()
                .truncate()
                .text_role(theme::TextRole::MetricXs)
                .text_color(theme::fg::MUTED)
                .child(sub.into()),
        )
        .into_any_element()
}

fn legend_dot(label_text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .child(div().flex_none().size(px(6.)).rounded_full().bg(color))
        .child(
            div()
                .text_role(theme::TextRole::MetricXs)
                .text_color(theme::fg::MUTED)
                .child(label_text.into()),
        )
        .into_any_element()
}

fn perf(shell: &StudioShell, cx: &Context<StudioShell>) -> Vec<AnyElement> {
    let this = cx.entity();
    let dsp = shell.state.read(cx).runtime.dsp();
    let threads = shell.chrome.perf.threads();
    let thread_rows = threads.rows();
    let own_total = thread_rows
        .iter()
        .filter_map(|row| row.cpu_percent)
        .sum::<f32>();
    let any_cpu = thread_rows.iter().any(|row| row.cpu_percent.is_some());
    let rt_rows: Vec<&ThreadRow> = {
        let mut list: Vec<_> = thread_rows
            .iter()
            .filter(|row| row.class == ThreadClass::Rt)
            .collect();
        list.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.))
        });
        list
    };
    let rt_total: Option<f32> = rt_rows
        .iter()
        .any(|row| row.cpu_percent.is_some())
        .then(|| rt_rows.iter().filter_map(|r| r.cpu_percent).sum());
    let control_rows: Vec<&ThreadRow> = {
        let mut list: Vec<_> = thread_rows
            .iter()
            .filter(|row| row.class == ThreadClass::Control)
            .collect();
        list.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.))
        });
        list
    };
    let ui_rows: Vec<&ThreadRow> = {
        let mut list: Vec<_> = thread_rows
            .iter()
            .filter(|row| row.class == ThreadClass::Ui)
            .collect();
        list.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.))
        });
        list
    };
    let plugin_rows: Vec<&ThreadRow> = {
        let mut list: Vec<_> = thread_rows
            .iter()
            .filter(|row| row.class == ThreadClass::Plugin)
            .collect();
        list.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.))
        });
        list
    };

    let moiren_hist: Vec<f32> = threads.moiren_history().iter().copied().collect();
    let rt_hist: Vec<f32> = threads.master_history().iter().copied().collect();
    let dsp_hist: Vec<f32> = shell.chrome.perf.dsp_history().iter().copied().collect();
    let sys_hist: Vec<f32> = shell.chrome.perf.history().iter().copied().collect();
    let peak = moiren_hist
        .iter()
        .chain(rt_hist.iter())
        .chain(dsp_hist.iter())
        .copied()
        .fold(0.0_f32, f32::max);
    let fg_max = chart_ceiling(peak);

    let kpis = div()
        .flex()
        .w_full()
        .gap(px(theme::SPACE_1_5))
        .child(perf_kpi(
            t!("Moiren threads"),
            if any_cpu {
                format!("{own_total:.1}%")
            } else {
                "—".into()
            },
            theme::signal::INPUT,
            rt_total
                .map(|pct| t!("RT %{value}", value = format!("{pct:.1}%")).into_owned())
                .unwrap_or_else(|| t!("RT —").into_owned()),
        ))
        .child(perf_kpi(
            t!("DSP load"),
            dsp.map(|l| format!("{:.1}%", l.average))
                .unwrap_or_else(|| "—".into()),
            theme::border::FOCUS,
            dsp.map(|l| t!("Peak %{peak}", peak = format!("{:.1}%", l.peak)).into_owned())
                .unwrap_or_else(|| "—".into()),
        ))
        .child(perf_kpi(
            t!("System CPU"),
            shell
                .chrome
                .perf
                .current()
                .map(|pct| format!("{pct:.1}%"))
                .unwrap_or_else(|| "—".into()),
            theme::fg::PRIMARY,
            t!("60 s"),
        ))
        .into_any_element();

    let legend = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(legend_dot(t!("Moiren"), theme::signal::INPUT))
                .child(legend_dot(t!("DSP"), theme::border::FOCUS))
                .child(legend_dot(t!("RT"), theme::node::SOURCE))
                .child(legend_dot(t!("System"), theme::fg::MUTED)),
        )
        .child(
            div()
                .flex_none()
                .text_role(theme::TextRole::MetricXs)
                .text_color(theme::fg::MUTED)
                .child(format!("0–{fg_max:.0}%")),
        )
        .into_any_element();

    let chart = div()
        .w_full()
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::surface::CANVAS)
        .border_1()
        .border_color(theme::border::DEFAULT)
        .overflow_hidden()
        .child(perf_chart(moiren_hist, dsp_hist, rt_hist, sys_hist, fg_max))
        .into_any_element();

    let mut list_items = div()
        .id("status-perf-list")
        .w_full()
        .max_h(px(PERF_LIST_MAX_HEIGHT))
        .flex()
        .flex_col()
        .gap(px(2.))
        .overflow_y_scroll()
        .track_scroll(&shell.chrome.perf_scroll)
        .restrict_scroll_to_axis()
        .on_scroll_wheel(notify_owner(cx.entity()));

    if !threads.sampled() {
        list_items = list_items.child(note(t!("Sampling…")));
    } else if !threads.os_data() {
        list_items = list_items.child(note(t!("Thread CPU sampling is Windows-only")));
    }
    let mut has_group = false;
    let push_group = |list: Stateful<Div>,
                      has_group: &mut bool,
                      title: SharedString,
                      rows: &[&ThreadRow],
                      empty_note: Option<SharedString>| {
        let subtotal: Option<f32> = rows
            .iter()
            .any(|row| row.cpu_percent.is_some())
            .then(|| rows.iter().filter_map(|row| row.cpu_percent).sum());
        let mut out = list
            .when(*has_group, |el| el.child(div().pt(px(4.)).child(divider())))
            .child(group_header(title, subtotal));
        *has_group = true;
        if let Some(msg) = empty_note.filter(|_| rows.is_empty()) {
            out = out.child(
                div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .text_role(theme::TextRole::MetricXs)
                    .text_color(theme::fg::MUTED)
                    .child(msg),
            );
        } else {
            for row in rows {
                out = out.child(thread_row(row, fg_max));
            }
        }
        out
    };
    if !rt_rows.is_empty() {
        list_items = push_group(
            list_items,
            &mut has_group,
            t!("Realtime threads").into_owned().into(),
            &rt_rows,
            None,
        );
    }
    if !control_rows.is_empty() {
        list_items = push_group(
            list_items,
            &mut has_group,
            t!("Control threads").into_owned().into(),
            &control_rows,
            None,
        );
    }
    if !ui_rows.is_empty() {
        list_items = push_group(
            list_items,
            &mut has_group,
            t!("User interface").into_owned().into(),
            &ui_rows,
            None,
        );
    }
    list_items = push_group(
        list_items,
        &mut has_group,
        t!("Plugin host").into_owned().into(),
        &plugin_rows,
        Some(t!("No plugin host thread").into_owned().into()),
    );
    let (other_percent, other_threads) = threads.other();
    if other_threads > 0 {
        list_items = list_items
            .child(div().pt(px(4.)).child(divider()))
            .child(other_row(other_threads, other_percent, fg_max));
        if threads.native_callbacks_advanced() {
            list_items =
                list_items.child(note(t!("Includes the driver-owned ASIO callback thread")));
        }
    }

    let list_region = scroll_region(
        "scrollbar-status-perf",
        &shell.chrome.perf_scroll,
        ScrollbarAxis::Vertical,
        list_items.gpui_test_observe(),
    )
    .w_full()
    .into_any_element();

    vec![
        header(
            t!("Performance"),
            Some(t!("Last 60 s · 1 Hz").into_owned().into()),
            Some(
                ActionButton::new("status-perf-reset", t!("Reset"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Xs)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.chrome.perf.reset_threads();
                            cx.notify();
                        })
                    })
                    .into_any_element(),
            ),
        ),
        kpis,
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(legend)
            .child(chart)
            .into_any_element(),
        list_region,
    ]
}

fn group_header(title: SharedString, subtotal: Option<f32>) -> AnyElement {
    div()
        .h(px(18.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .text_role(theme::TextRole::MetricXs)
                .text_color(theme::fg::MUTED)
                .child(title),
        )
        .when_some(subtotal, |row, pct| {
            row.child(
                div()
                    .flex_none()
                    .text_role(theme::TextRole::MetricXs)
                    .text_color(theme::fg::MUTED)
                    .child(format!("{pct:.1}%")),
            )
        })
        .into_any_element()
}

fn util_bar(percent: Option<f32>, max_percent: f32, color: Hsla) -> AnyElement {
    let frac = percent
        .map(|pct| (pct / max_percent.max(1.)).clamp(0., 1.))
        .unwrap_or(0.);
    div()
        .flex_none()
        .w(px(UTIL_BAR_W))
        .h(px(4.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(theme::meter::TRACK)
        .when(frac > 0., |track| {
            track.child(div().h_full().w(relative(frac)).bg(color))
        })
        .into_any_element()
}

fn other_row(count: usize, percent: Option<f32>, fg_max: f32) -> AnyElement {
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .flex_none()
                .size(px(6.))
                .rounded_full()
                .bg(theme::fg::DISABLED),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_role(theme::TextRole::Label)
                .text_color(theme::fg::SECONDARY)
                .child(format!(
                    "{} · {}",
                    t!("Other threads"),
                    t!("%{count} unnamed", count = count)
                )),
        )
        .child(util_bar(percent, fg_max, theme::fg::MUTED))
        .child(
            div()
                .flex_none()
                .w(px(PERF_CPU_COLUMN))
                .flex()
                .justify_end()
                .text_role(theme::TextRole::MetricXs)
                .text_color(theme::fg::SECONDARY)
                .child(
                    percent
                        .map(|pct| format!("{pct:.1}%"))
                        .unwrap_or_else(|| "—".into()),
                ),
        )
        .into_any_element()
}

/// Compact single-line thread row: colored dot, name, inline combined
/// rate/detail, micro utilization bar, CPU%, and conditional over-budget pill.
fn thread_row(row: &ThreadRow, fg_max: f32) -> AnyElement {
    let dot = match row.class {
        ThreadClass::Rt => theme::node::SOURCE,
        ThreadClass::Ui => theme::border::FOCUS,
        ThreadClass::Control | ThreadClass::Plugin => theme::fg::MUTED,
    };
    let meta = match (row.rate, row.detail.as_deref()) {
        (Some(rate), Some(detail)) => Some(format!("{rate:.0}/s · {detail}")),
        (Some(rate), None) => Some(format!("{rate:.0}/s")),
        (None, Some(detail)) => Some(detail.to_owned()),
        (None, None) => None,
    };
    let cpu = row
        .cpu_percent
        .map(|percent| format!("{percent:.1}%"))
        .unwrap_or_else(|| "—".into());
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_role(theme::TextRole::Label)
                .text_color(theme::fg::PRIMARY)
                .child(row.name.clone()),
        )
        .when_some(meta, |r, text| {
            r.child(
                div()
                    .flex_none()
                    .text_role(theme::TextRole::MetricXs)
                    .text_color(theme::fg::MUTED)
                    .child(text),
            )
        })
        .child(util_bar(row.cpu_percent, fg_max, dot))
        .child(
            div()
                .flex_none()
                .w(px(PERF_CPU_COLUMN))
                .flex()
                .justify_end()
                .text_role(theme::TextRole::MetricXs)
                .text_color(if row.cpu_percent.is_some_and(|pct| pct > 0.) {
                    theme::fg::PRIMARY
                } else {
                    theme::fg::MUTED
                })
                .child(cpu),
        )
        .when(row.over_budget > 0, |r| {
            r.child(
                div()
                    .flex_none()
                    .px(px(4.))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::soft(theme::status::WARNING))
                    .text_role(theme::TextRole::MetricXs)
                    .text_color(theme::status::WARNING)
                    .child(format!("!{}", row.over_budget)),
            )
        })
        .into_any_element()
}

/// Multi-series telemetry chart over the last 60 seconds: muted System CPU
/// context on a fixed 0–100% scale, with Moiren, DSP, and RT Master traces on
/// an auto-scaled foreground ceiling (`0..fg_max`).
fn perf_chart(
    moiren: Vec<f32>,
    dsp: Vec<f32>,
    rt: Vec<f32>,
    system: Vec<f32>,
    fg_max: f32,
) -> AnyElement {
    let paint_series = |window: &mut Window,
                        bounds: Bounds<Pixels>,
                        history: &[f32],
                        max_val: f32,
                        stroke: Hsla,
                        stroke_w: f32,
                        fill_alpha: Option<f32>| {
        if history.len() < 2 || max_val <= 0. {
            return;
        }
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        let step = width / (HISTORY_LEN - 1) as f32;
        let x_of = |i: usize| bounds.right() - px((history.len() - 1 - i) as f32 * step);
        let y_of = |v: f32| bounds.top() + px(height - (v / max_val).clamp(0., 1.) * height);
        if let Some(alpha) = fill_alpha {
            let mut area = PathBuilder::fill();
            area.move_to(point(x_of(0), bounds.bottom()));
            for (i, v) in history.iter().enumerate() {
                area.line_to(point(x_of(i), y_of(*v)));
            }
            area.line_to(point(bounds.right(), bounds.bottom()));
            area.close();
            if let Ok(path) = area.build() {
                window.paint_path(path, stroke.alpha(alpha));
            }
        }
        let mut line = PathBuilder::stroke(px(stroke_w));
        for (i, v) in history.iter().enumerate() {
            let p = point(x_of(i), y_of(*v));
            if i == 0 {
                line.move_to(p);
            } else {
                line.line_to(p);
            }
        }
        if let Ok(path) = line.build() {
            window.paint_path(path, stroke);
        }
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let height = f32::from(bounds.size.height);
            for mark in [0.25_f32, 0.5, 0.75] {
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left(), bounds.top() + px(height * (1. - mark))),
                        size(bounds.size.width, px(theme::HAIRLINE_W)),
                    ),
                    theme::border::HAIRLINE,
                ));
            }
            paint_series(
                window,
                bounds,
                &system,
                100.,
                theme::fg::MUTED.opacity(0.45),
                1.0,
                Some(0.10),
            );
            paint_series(
                window,
                bounds,
                &moiren,
                fg_max,
                theme::signal::INPUT,
                1.5,
                Some(0.14),
            );
            paint_series(
                window,
                bounds,
                &dsp,
                fg_max,
                theme::border::FOCUS,
                1.5,
                None,
            );
            paint_series(window, bounds, &rt, fg_max, theme::node::SOURCE, 1.25, None);
        },
    )
    .w_full()
    .h(px(PERF_CHART_HEIGHT))
    .into_any_element()
}

/// A group's quiet caption row.
fn group_caption(caption: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(px(theme::TEXT_CAPTION))
        .text_color(theme::fg::MUTED)
        .child(caption.into())
        .into_any_element()
}

// --- Engine information -----------------------------------------------------

fn format(shell: &StudioShell, cx: &Context<StudioShell>) -> Vec<AnyElement> {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let master = presentation::master_stream(snapshot);
    let mut rows = vec![header(t!("Engine information"), None, None)];
    if let Some(stream) = master.as_ref() {
        rows.push(group_caption(t!("Measured")));
        rows.push(kv(t!("Device format"), t!(stream.format.title())));
        rows.push(kv(t!("Backend"), backend_text(stream.backend, stream.mode)));
        if let Some((input, output)) = stream.driver_latency {
            rows.push(kv(
                t!("Driver latency"),
                t!(
                    "In %{input} / out %{output} smp",
                    input = input,
                    output = output
                ),
            ));
        }
        rows.push(kv(
            t!("Buffer"),
            presentation::buffer_text(stream.buffer_frames, stream.sample_rate),
        ));
        rows.push(divider());
    }
    // The request the measured device belongs to: the running session's
    // applied request when one exists, the saved request (next start) when
    // no session runs. The bar marks the same distinction on its own items.
    let (settings, source) = super::config_request(snapshot);
    rows.push(group_caption(match source {
        super::ReadoutSource::Applied => t!("Applied"),
        _ => t!("Requested"),
    }));
    rows.push(kv(
        t!("Processing format"),
        presentation::format_short_text(
            settings.processing.sample_rate,
            Some(
                t!(settings.processing.precision.title())
                    .into_owned()
                    .into(),
            ),
        ),
    ));
    // The bar's buffer item carries the processing block here and the device
    // stream's buffer under Measured; two different facts need two labels.
    rows.push(kv(
        t!("Processing block"),
        presentation::buffer_text(
            settings.processing.block_frames,
            settings.processing.sample_rate,
        ),
    ));
    let blocks = state.runtime.xruns.blocks();
    if blocks > 0 {
        rows.push(kv(t!("Rendered blocks"), format!("{blocks}")));
    }
    rows
}

fn backend_text(
    backend: moiren_engine::audio_config::AudioBackend,
    mode: moiren_engine::node::DeviceMode,
) -> String {
    match backend {
        moiren_engine::audio_config::AudioBackend::Asio => {
            t!("ASIO driver (driver owns mode)").into_owned()
        }
        moiren_engine::audio_config::AudioBackend::Wasapi => {
            format!("WASAPI / {}", t!(mode.title()))
        }
    }
}
