//! Dynamics transfer curves and fixed-depth ducker time envelope.

use super::graph_canvas::curves::DynamicsCurve;
use super::*;
use crate::service::{AppRequest, BuiltinParameter, CompressorParameter, GraphEdit};
use crate::ui::inspector::dials::DynamicsDrag;
use crate::ui::theme;
use crate::ui::widgets::fader::LabelShapes;
use crate::ui::widgets::plot::{self, Plot, XAxis};
use gpui_kit::{
    AnyElement, App, Bounds, CursorStyle, Entity, Hsla, MouseButton, Pixels, TextAlign, Window,
    canvas, fill, point, px, size,
};
use moiren_core::graph::{NodeId, NodeKind};
use moiren_engine::processor::{DynamicsPoint, EffectiveSource};

pub(crate) const DYNAMICS_INSPECTOR_HEIGHT: f32 = 180.;

fn host(height: f32) -> gpui_kit::Div {
    div().flex_none().h(px(height))
}

pub(crate) fn dynamics_section(
    this: Entity<StudioShell>,
    kind: NodeKind,
    entry: &crate::service::GraphNodeState,
    node: NodeId,
    plots: super::InspectorPlotFrame,
    height: f32,
) -> AnyElement {
    let curve = dynamics_curve(kind, entry);
    let tint = super::node_catalog::kind_tint(kind);
    plot_section(this, kind, height, node, plots, move |bounds, window| {
        paint_dynamics_plot(bounds, curve, tint, theme::RADIUS_MD, 1., window)
    })
}

pub(in crate::ui) fn ducker_section(
    this: Entity<StudioShell>,
    settings: moiren_engine::processor::DuckerSettings,
    node: NodeId,
    plots: super::InspectorPlotFrame,
) -> AnyElement {
    plot_section(
        this,
        NodeKind::Ducker,
        DYNAMICS_INSPECTOR_HEIGHT,
        node,
        plots,
        move |bounds, window| paint_ducker_plot(bounds, &settings, 1., window),
    )
}

fn start_dynamics_drag(
    entry: &crate::service::GraphNodeState,
    node: NodeId,
    kind: NodeKind,
    position: gpui_kit::Point<Pixels>,
) -> Option<DynamicsDrag> {
    let (primary, secondary) = match kind {
        NodeKind::Compressor => (entry.compressor.threshold_db, entry.compressor.ratio),
        NodeKind::Limiter => (entry.builtin.limiter()?.threshold_db, 0.),
        NodeKind::Gate => {
            let s = entry.builtin.gate()?;
            (s.threshold_db, s.ratio)
        }
        NodeKind::Expander => {
            let s = entry.builtin.expander()?;
            (s.threshold_db, s.ratio)
        }
        NodeKind::Ducker => {
            let s = entry.builtin.ducker()?;
            (s.threshold_db, s.depth_db)
        }
        _ => return None,
    };
    Some(DynamicsDrag {
        node,
        primary,
        secondary,
        last_pos: position,
    })
}

fn apply_dynamics_drag(
    shell: &mut StudioShell,
    kind: NodeKind,
    mut drag: DynamicsDrag,
    position: gpui_kit::Point<Pixels>,
    bounds: Bounds<Pixels>,
    fine: bool,
    cx: &mut Context<StudioShell>,
) {
    let node = drag.node;
    let delta = position - drag.last_pos;
    drag.last_pos = position;
    let width = f64::from(bounds.size.width).max(1.);
    let height = f64::from(bounds.size.height).max(1.);
    let sensitivity = if fine { 0.2 } else { 1. };
    let dx_frac = f64::from(delta.x) / width * sensitivity;
    let dy_frac = f64::from(delta.y) / height * sensitivity;
    let prev_primary = drag.primary;
    let prev_secondary = drag.secondary;
    let mut edits: Vec<GraphEdit> = Vec::with_capacity(2);
    match kind {
        NodeKind::Compressor => {
            let (min, max) = {
                let snapshot = &shell.state.read(cx).snapshot;
                snapshot
                    .graph
                    .node(node)
                    .map(|e| DynamicsCurve::compressor(&e.compressor).plot_range())
                    .unwrap_or((-60., 6.))
            };
            let (t_min, t_max) = CompressorParameter::Threshold.range();
            drag.primary = (drag.primary + dx_frac * (max - min)).clamp(t_min, t_max);
            if (drag.primary - prev_primary).abs() > 1e-6 {
                edits.push(GraphEdit::SetCompressor {
                    node,
                    parameter: CompressorParameter::Threshold,
                    value: drag.primary,
                });
            }
            let (r_min, r_max) = CompressorParameter::Ratio.range();
            drag.secondary = (drag.secondary * 2f64.powf(dy_frac * 3.)).clamp(r_min, r_max);
            if (drag.secondary - prev_secondary).abs() > 1e-6 {
                edits.push(GraphEdit::SetCompressor {
                    node,
                    parameter: CompressorParameter::Ratio,
                    value: drag.secondary,
                });
            }
        }
        NodeKind::Limiter => {
            let (min, max) = (-60., 6.);
            drag.primary = (drag.primary + dx_frac * (max - min)).clamp(-60., 0.);
            if (drag.primary - prev_primary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::LimiterThreshold,
                    value: drag.primary,
                });
            }
        }
        NodeKind::Gate => {
            let (min, max) = (-60., 6.);
            drag.primary = (drag.primary + dx_frac * (max - min)).clamp(-80., 0.);
            if (drag.primary - prev_primary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::GateThreshold,
                    value: drag.primary,
                });
            }
            drag.secondary = (drag.secondary * 2f64.powf(dy_frac * 3.)).clamp(1., 100.);
            if (drag.secondary - prev_secondary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::GateRatio,
                    value: drag.secondary,
                });
            }
        }
        NodeKind::Expander => {
            let (min, max) = (-60., 6.);
            drag.primary = (drag.primary + dx_frac * (max - min)).clamp(-80., 0.);
            if (drag.primary - prev_primary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::ExpanderThreshold,
                    value: drag.primary,
                });
            }
            drag.secondary = (drag.secondary * 2f64.powf(dy_frac * 3.)).clamp(1., 20.);
            if (drag.secondary - prev_secondary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::ExpanderRatio,
                    value: drag.secondary,
                });
            }
        }
        NodeKind::Ducker => {
            let (min, max) = DUCKER_RANGE;
            drag.primary = (drag.primary + dx_frac * (max - min)).clamp(-80., 0.);
            if (drag.primary - prev_primary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::DuckerThreshold,
                    value: drag.primary,
                });
            }
            drag.secondary = (drag.secondary + dy_frac * (max - min)).clamp(0., 60.);
            if (drag.secondary - prev_secondary).abs() > 1e-6 {
                edits.push(GraphEdit::SetBuiltinParameter {
                    node,
                    parameter: BuiltinParameter::DuckerDepth,
                    value: drag.secondary,
                });
            }
        }
        _ => {}
    }
    shell.inspector.update(cx, |inspector, _| {
        inspector.dials.dynamics_drag = Some(drag)
    });
    if !edits.is_empty() {
        shell.state.update(cx, |state, _| {
            for edit in edits {
                state.dispatch(AppRequest::EditGraph(edit));
            }
        });
    }
}

fn plot_section(
    this: Entity<StudioShell>,
    kind: NodeKind,
    height: f32,
    node: NodeId,
    plots: super::InspectorPlotFrame,
    paint: impl Fn(Bounds<Pixels>, &mut Window) + 'static,
) -> AnyElement {
    let plate_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::default()));
    let canvas_bounds = plate_bounds.clone();
    let release = {
        let this = this.clone();
        move |_: &gpui_kit::MouseUpEvent, window: &mut Window, cx: &mut App| {
            this.update(cx, |shell, cx| {
                shell
                    .inspector
                    .update(cx, |inspector, _| inspector.dials.dynamics_drag = None);
            });
            window.refresh();
        }
    };
    let cursor = if kind == NodeKind::Limiter {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::OpenHand
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(
            host(height)
                .id("dynamics-curve")
                .relative()
                .m(px(theme::SPACE_3))
                .rounded(px(theme::RADIUS_MD))
                .overflow_hidden()
                .cursor(cursor)
                .on_mouse_down(MouseButton::Left, {
                    let this = this.clone();
                    move |event, window, cx| {
                        this.update(cx, |shell, cx| {
                            let drag =
                                shell
                                    .state
                                    .read(cx)
                                    .snapshot
                                    .graph
                                    .node(node)
                                    .and_then(|entry| {
                                        start_dynamics_drag(entry, node, kind, event.position)
                                    });
                            if drag.is_some() {
                                shell.inspector.update(cx, |inspector, _| {
                                    inspector.dials.dynamics_drag = drag;
                                });
                            }
                        });
                        window.refresh();
                        cx.stop_propagation();
                    }
                })
                .on_mouse_move({
                    let this = this.clone();
                    move |event, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        this.update(cx, |shell, cx| {
                            let Some(drag) = shell.inspector.read(cx).dials.dynamics_drag else {
                                return;
                            };
                            if drag.node != node {
                                return;
                            }
                            apply_dynamics_drag(
                                shell,
                                kind,
                                drag,
                                event.position,
                                plate_bounds.get(),
                                event.modifiers.shift,
                                cx,
                            );
                        });
                        window.refresh();
                    }
                })
                .on_mouse_up(MouseButton::Left, release.clone())
                .on_mouse_up_out(MouseButton::Left, release)
                .gpui_test_observe()
                .child(
                    canvas(
                        move |bounds, window, _| {
                            canvas_bounds.set(bounds);
                            // The cached panel freezes per-frame paint, so the
                            // live attenuation point must ride the inspector's
                            // plot layer; this canvas only publishes the plate.
                            plots.update(|tracks| {
                                tracks.register(node, bounds, window.content_mask())
                            });
                            bounds
                        },
                        move |bounds, _, window, _| {
                            paint(bounds, window);
                        },
                    )
                    .size_full(),
                ),
        )
        .into_any_element()
}

/// The dynamics family's transfer curve for `kind`, read from the node state
/// the inspector shows. Both the cached canvas and the live plot layer build
/// it here so the static curve and the work point share one shape.
pub(in crate::ui) fn dynamics_curve(
    kind: moiren_core::graph::NodeKind,
    entry: &crate::service::GraphNodeState,
) -> DynamicsCurve {
    use moiren_core::graph::NodeKind;
    match kind {
        NodeKind::Expander => entry.builtin.expander().map(DynamicsCurve::expander),
        NodeKind::Gate => entry.builtin.gate().map(DynamicsCurve::gate),
        NodeKind::Limiter => entry.builtin.limiter().map(DynamicsCurve::limiter),
        _ => Some(DynamicsCurve::compressor(&entry.compressor)),
    }
    .expect("dynamics node has matching builtin settings")
}

/// The transfer plot's frame: the card or inspector rect inset by one
/// stroke so the reference and threshold caps stay inside the plate at
/// every zoom. Shared with the hot layer's work-point paint so the dot
/// rides exactly the same mapping as the cached curve.
pub(in crate::ui) fn transfer_plot(bounds: Bounds<Pixels>, scale: f32) -> Option<Plot> {
    let inset = px(scale);
    Plot::new(Bounds {
        origin: bounds.origin + point(inset, inset),
        size: size(
            (bounds.size.width - inset * 2.).max(px(0.)),
            (bounds.size.height - inset * 2.).max(px(0.)),
        ),
    })
}

/// The two plots share one work-point transport, but Ducker's vertical
/// axis is gain rather than wet transfer. An external key is never a main
/// input meter: use the same sidechain tint on both surfaces.
#[derive(Clone, Copy)]
pub(in crate::ui) enum WorkPlot {
    Transfer(DynamicsCurve),
    Ducker,
}

impl WorkPlot {
    fn marker(self, point: DynamicsPoint, plot: &Plot) -> Option<(f32, f32)> {
        let ((min, max), (x, y)) = match self {
            Self::Transfer(curve) => (curve.plot_range(), DynamicsCurve::work_point_db(point)),
            Self::Ducker => (
                DUCKER_RANGE,
                (f64::from(point.input_db), -f64::from(point.reduction_db)),
            ),
        };
        if !x.is_finite()
            || !y.is_finite()
            || x < min
            || point.source == EffectiveSource::ExternalSilent
        {
            return None;
        }
        Some((
            plot.x_of(x, min, max),
            plot.y_of(y.clamp(min, max), min, max),
        ))
    }

    pub(in crate::ui) fn paint(
        self,
        bounds: Bounds<Pixels>,
        point: DynamicsPoint,
        tint: Hsla,
        scale: f32,
        window: &mut Window,
    ) {
        let Some(plot) = transfer_plot(bounds, scale) else {
            return;
        };
        let Some(center) = self.marker(point, &plot) else {
            return;
        };
        let tint = if point.source == EffectiveSource::External {
            theme::meter::SIDECHAIN
        } else {
            tint
        };
        plot::clip(&plot, window, |window| {
            plot::work_point(center, tint, scale, window)
        });
    }
}

/// The static transfer curve at detail scale, painted through the shared
/// plotting language: the plate, unity reference, threshold rule and the
/// transfer stroke in the kind's tint. Only the hot layer paints a dot.
pub(in crate::ui) fn paint_dynamics_plot(
    bounds: Bounds<Pixels>,
    curve: DynamicsCurve,
    tint: Hsla,
    radius: f32,
    scale: f32,
    window: &mut Window,
) {
    let Some(plot) = transfer_plot(bounds, scale) else {
        return;
    };
    let (min, max) = curve.plot_range();
    let at = |x: f64, y: f64| (plot.x_of(x, min, max), plot.y_of(y, min, max));
    plot::background(&plot, radius, window);
    plot::clip(&plot, window, |window| {
        if scale >= 0.75 {
            for db in [-48., -24., 0.] {
                if (min..=max).contains(&db) {
                    let rule_color = if db == 0. {
                        theme::border::STRONG.opacity(0.6)
                    } else {
                        theme::border::HAIRLINE
                    };
                    plot::hline(&plot, plot.y_of(db, min, max), rule_color, scale, window);
                    plot::vline(&plot, plot.x_of(db, min, max), rule_color, scale, window);
                }
            }
        }
        let (from, to) = (at(min, min), at(max, max));
        plot::reference(from, to, theme::border::HAIRLINE, scale.max(0.75), window);
        let threshold = curve.input_threshold_db();
        if (min..=max).contains(&threshold) {
            let x = plot.x_of(threshold, min, max);
            plot::vline(&plot, x, theme::border::STRONG, scale.max(0.75), window);
        }
        let points = curve.plot_points(min, max, 64);
        plot::curve(
            &plot,
            points.iter().copied(),
            plot::Domain::new(XAxis::Linear, (min, max), (min, max)),
            tint,
            plot::curve_width(scale),
            window,
        );
    });
}

const GR_METER_MAX_DB: f32 = 24.;
const GR_BAR_WIDTH: f32 = 4.;

/// Inspector-only overlay for dynamics plots: live GR bar on the right edge,
/// observed gain reduction top-right when a real observation is present, and
/// live threshold/ratio (or ceiling/depth) readout top-left only while dragging
/// so static text does not duplicate the dial bank below.
pub(in crate::ui) fn paint_dynamics_overlay(
    bounds: Bounds<Pixels>,
    kind: NodeKind,
    drag: Option<DynamicsDrag>,
    point_obs: Option<DynamicsPoint>,
    labels: &mut LabelShapes,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(plot) = transfer_plot(bounds, 1.) else {
        return;
    };
    let tint = if kind == NodeKind::Ducker {
        theme::meter::SIDECHAIN
    } else {
        super::node_catalog::kind_tint(kind)
    };
    let active_obs = point_obs.filter(|p| {
        p.reduction_db.is_finite()
            && p.input_db.is_finite()
            && p.source != EffectiveSource::ExternalSilent
    });
    if let Some(obs) = active_obs
        && obs.reduction_db > 0.05
    {
        let frac = (obs.reduction_db / GR_METER_MAX_DB).clamp(0., 1.);
        let bar_h = plot.height() * frac;
        let bar_tint = if obs.source == EffectiveSource::External {
            theme::meter::SIDECHAIN
        } else {
            tint
        };
        window.paint_quad(
            fill(
                Bounds::new(
                    point(
                        px(plot.left() + plot.width() - GR_BAR_WIDTH - 2.),
                        px(plot.top() + 2.),
                    ),
                    size(px(GR_BAR_WIDTH), px((bar_h - 4.).max(2.))),
                ),
                bar_tint.opacity(0.85),
            )
            .corner_radii(px(2.)),
        );
    }
    let text_size = theme::TEXT_XS;
    let top = px(plot.top() + 3.);
    if let Some(drag) = drag {
        let summary = dynamics_drag_summary(kind, drag);
        if !summary.is_empty() {
            labels.paint_text(
                &summary,
                point(px(plot.left() + 5.), top),
                text_size,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
    if let Some(obs) = active_obs {
        let gr_text = gr_readout_text(obs.reduction_db);
        labels.paint_text(
            &gr_text,
            point(px(plot.left()), top),
            text_size,
            TextAlign::Right,
            Some(px((plot.width() - GR_BAR_WIDTH - 8.).max(0.))),
            window,
            cx,
        );
    }
}

fn dynamics_drag_summary(kind: NodeKind, drag: DynamicsDrag) -> String {
    match kind {
        NodeKind::Compressor | NodeKind::Gate | NodeKind::Expander => {
            format!("{:.1} dB · {:.1}:1", drag.primary, drag.secondary)
        }
        NodeKind::Limiter => format!("{:.1} dB", drag.primary),
        NodeKind::Ducker => format!("{:.1} dB · \u{2212}{:.1} dB", drag.primary, drag.secondary),
        _ => String::new(),
    }
}

fn gr_readout_text(reduction_db: f32) -> String {
    format!("GR \u{2212}{:.1} dB", reduction_db.max(0.))
}

/// Rising sidechain levels switch the main gain from unity to the fixed
/// attenuation. Hold, hysteresis and ramps affect runtime, not this target.
fn ducker_step(settings: &moiren_engine::processor::DuckerSettings) -> [(f64, f64); 4] {
    let threshold = settings.threshold_db;
    let gain = -settings.depth_db;
    [
        (DUCKER_RANGE.0, 0.),
        (threshold, 0.),
        (threshold, gain),
        (DUCKER_RANGE.1, gain),
    ]
}

// Fixed axes leave a little headroom on both sides of the -80..0 dBFS
// threshold domain. Changing a parameter never rescales the plot.
const DUCKER_RANGE: (f64, f64) = (-86., 6.);

pub(in crate::ui) fn paint_ducker_plot(
    bounds: Bounds<Pixels>,
    settings: &moiren_engine::processor::DuckerSettings,
    scale: f32,
    window: &mut Window,
) {
    let Some(plot) = transfer_plot(bounds, scale) else {
        return;
    };
    let (min, max) = DUCKER_RANGE;
    plot::background(&plot, 3. * scale, window);
    plot::clip(&plot, window, |window| {
        plot::hline(
            &plot,
            plot.y_of(0., min, max),
            theme::border::HAIRLINE,
            scale.max(0.75),
            window,
        );
        plot::vline(
            &plot,
            plot.x_of(settings.threshold_db, min, max),
            theme::border::STRONG,
            scale.max(0.75),
            window,
        );
        plot::curve(
            &plot,
            ducker_step(settings),
            plot::Domain::new(XAxis::Linear, DUCKER_RANGE, DUCKER_RANGE),
            super::node_catalog::kind_tint(moiren_core::graph::NodeKind::Ducker),
            plot::curve_width(scale),
            window,
        );
    });
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    // Explicit imports: the pages prelude re-exports gpui's test macro, so a
    // plain `#[test]` under the module glob would expand into itself.
    use super::{DynamicsPoint, EffectiveSource, WorkPlot, transfer_plot};
    use crate::service::{AppRequest, GraphEdit};
    use crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve;
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell, wait_for};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, point, px, size};
    use moiren_core::graph::NodeKind;
    use std::time::Duration;

    #[test]
    fn detector_moves_the_dot_horizontally_and_attenuation_moves_it_down() {
        let curve = DynamicsCurve::compressor(&Default::default());
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(200.)));
        let plot = transfer_plot(bounds, 1.0).unwrap();
        let marker = |input_db, reduction_db| {
            WorkPlot::Transfer(curve).marker(
                DynamicsPoint {
                    input_db,
                    reduction_db,
                    trim_db: 0.,
                    source: EffectiveSource::Internal,
                },
                &plot,
            )
        };
        let light = marker(-20., 3.).unwrap();
        let heavy = marker(-20., 9.).unwrap();
        assert!(marker(-10., 3.).unwrap().0 > light.0);
        assert_eq!(light.0, heavy.0);
        assert!(heavy.1 > light.1);
        assert!(marker(-120., 0.).is_none());
        assert_eq!(marker(-50., 80.).unwrap().1, plot.top() + plot.height());
    }

    /// The dynamics inspector crosses the same cached/hot boundary as the EQ
    /// editor: the cached canvas freezes per-frame paint, so the transfer
    /// curve's plate is registered there and the sidebar's plot layer paints
    /// it. A layer assembled with a different frame compiles and paints
    /// nothing forever, so the surface censuses both sides.
    #[gpui_kit::test]
    fn the_inspector_plot_layer_registers_and_paints_a_dynamics_plate(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, cx, runtime) = test_shell(cx);
        cx.update(|window, cx| {
            window.resize(size(px(1440.), px(900.)));
            window.render_frame(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: NodeKind::Compressor,
                    channels: 2,
                }));
            });
        });
        let compressor = wait_for(Duration::from_secs(3), || {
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
            shell.presentation.workspace = WorkspaceView::Page(Page::Graph);
            shell.chrome.inspector_open = true;
            shell.selection.node = Some(compressor);
            cx.notify();
        });
        settle_panels(cx);
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        });
        let (registered, painted) = view.update(cx, |shell, cx| {
            let plots = shell.inspector.read(cx).plot_layer.read(cx).surface();
            let plots = plots.borrow();
            (plots.registered_plots(), plots.painted_plots())
        });
        assert!(
            registered > 0,
            "the dynamics inspector must register its plate with the plot layer"
        );
        assert!(
            painted >= registered,
            "the plot layer must paint every registered dynamics plate"
        );
        finish_service(runtime);
    }

    #[gpui_kit::test]
    fn dragging_the_compressor_curve_adjusts_threshold_and_ratio(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, cx, runtime) = test_shell(cx);
        cx.update(|window, cx| {
            window.resize(size(px(1440.), px(900.)));
            window.render_frame(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: NodeKind::Compressor,
                    channels: 2,
                }));
            });
        });
        let compressor = wait_for(Duration::from_secs(3), || {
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
            shell.presentation.workspace = WorkspaceView::Page(Page::Graph);
            shell.chrome.inspector_open = true;
            shell.selection.node = Some(compressor);
            cx.notify();
        });
        settle_panels(cx);
        let (before_thr, before_ratio) = view.update(cx, |shell, cx| {
            let comp = &shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(compressor)
                .unwrap()
                .compressor;
            (comp.threshold_db, comp.ratio)
        });
        let center = cx.update(|window, _| window.find("dynamics-curve").bounds().center());
        cx.simulate_mouse_down(center, gpui_kit::MouseButton::Left, Default::default());
        cx.simulate_mouse_move(
            center + point(px(30.), px(30.)),
            Some(gpui_kit::MouseButton::Left),
            Default::default(),
        );
        cx.simulate_mouse_up(
            center + point(px(30.), px(30.)),
            gpui_kit::MouseButton::Left,
            Default::default(),
        );
        let (after_thr, after_ratio) = wait_for(Duration::from_secs(3), || {
            view.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| state.poll());
                let comp = &shell
                    .state
                    .read(cx)
                    .snapshot
                    .graph
                    .node(compressor)
                    .unwrap()
                    .compressor;
                ((comp.threshold_db - before_thr).abs() > 0.5
                    && (comp.ratio - before_ratio).abs() > 0.1)
                    .then_some((comp.threshold_db, comp.ratio))
            })
        });
        assert!(after_thr > before_thr, "dragging right raises threshold");
        assert!(after_ratio > before_ratio, "dragging down increases ratio");
        finish_service(runtime);
    }
}

#[cfg(test)]
mod ducker_tests {
    use super::{DUCKER_RANGE, ducker_step};
    use crate::ui::widgets::plot::clip_segment;
    use moiren_engine::processor::DuckerSettings;

    #[test]
    fn ducker_maps_the_paired_sidechain_key_to_actual_gain() {
        use super::{DynamicsPoint, EffectiveSource, WorkPlot, transfer_plot};
        use gpui_kit::{Bounds, point, px, size};
        let plot = transfer_plot(
            Bounds::new(point(px(0.), px(0.)), size(px(202.), px(102.))),
            1.,
        )
        .unwrap();
        let key = DynamicsPoint {
            input_db: -20.,
            reduction_db: 7.,
            trim_db: 0.,
            source: EffectiveSource::External,
        };
        let (min, max) = DUCKER_RANGE;
        assert_eq!(
            WorkPlot::Ducker.marker(key, &plot),
            Some((plot.x_of(-20., min, max), plot.y_of(-7., min, max)))
        );
        assert!(
            WorkPlot::Ducker
                .marker(
                    DynamicsPoint {
                        source: EffectiveSource::ExternalSilent,
                        ..key
                    },
                    &plot
                )
                .is_none()
        );
    }

    #[test]
    fn ducker_threshold_moves_the_step_and_depth_sets_the_target_gain() {
        let settings = DuckerSettings::default();
        let (min, max) = DUCKER_RANGE;
        assert_eq!(
            ducker_step(&settings),
            [(min, 0.), (-32., 0.), (-32., -12.), (max, -12.)]
        );
        let moved = DuckerSettings {
            threshold_db: -54.,
            ..settings
        };
        assert_eq!(
            ducker_step(&moved),
            [(min, 0.), (-54., 0.), (-54., -12.), (max, -12.)]
        );
        let deeper = DuckerSettings {
            depth_db: 27.,
            ..moved
        };
        assert_eq!(
            ducker_step(&deeper),
            [(min, 0.), (-54., 0.), (-54., -27.), (max, -27.)]
        );
        let timing = DuckerSettings {
            attack_ms: 0.,
            hold_ms: 0.,
            release_ms: 10.,
            hysteresis_db: 0.,
            ..deeper
        };
        assert_eq!(ducker_step(&timing), ducker_step(&deeper));
    }

    #[test]
    fn ducker_extremes_fit_the_fixed_plot_and_zero_depth_stays_flat() {
        let (min, max) = DUCKER_RANGE;
        for threshold_db in [-80., 0.] {
            let settings = DuckerSettings {
                threshold_db,
                depth_db: 60.,
                ..Default::default()
            };
            for pair in ducker_step(&settings).windows(2) {
                assert_eq!(
                    clip_segment(pair[0], pair[1], min, max),
                    Some((pair[0], pair[1]))
                );
            }
            let flat = DuckerSettings {
                depth_db: 0.,
                ..settings
            };
            assert!(ducker_step(&flat).iter().all(|point| point.1 == 0.));
        }
    }

    #[test]
    fn dynamics_and_gr_readouts_use_unicode_minus() {
        use super::{DynamicsDrag, dynamics_drag_summary, gr_readout_text};
        use gpui_kit::{point, px};
        use moiren_core::graph::{LogicalGraph, NodeKind};

        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Ducker, 2).unwrap();
        let drag = DynamicsDrag {
            node,
            primary: -24.,
            secondary: 12.,
            last_pos: point(px(0.), px(0.)),
        };
        assert_eq!(
            dynamics_drag_summary(NodeKind::Ducker, drag),
            "-24.0 dB · \u{2212}12.0 dB"
        );
        assert_eq!(gr_readout_text(6.5), "GR \u{2212}6.5 dB");
    }
}
