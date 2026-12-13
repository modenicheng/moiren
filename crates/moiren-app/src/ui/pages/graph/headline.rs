//! Dynamics transfer curves and fixed-depth ducker time envelope.

use super::graph_canvas::curves::DynamicsCurve;
use super::*;
use crate::ui::theme;
use crate::ui::widgets::plot::{self, Plot, XAxis};
use gpui_kit::{AnyElement, Bounds, Hsla, Pixels, Window, canvas, point, px, size};
use moiren_core::graph::NodeId;
use moiren_engine::processor::{DynamicsPoint, EffectiveSource};

pub(crate) const DYNAMICS_INSPECTOR_HEIGHT: f32 = 180.;

fn host(height: f32) -> gpui_kit::Div {
    div().flex_none().h(px(height))
}

pub(crate) fn dynamics_section(
    kind: moiren_core::graph::NodeKind,
    entry: &crate::service::GraphNodeState,
    node: NodeId,
    plots: super::InspectorPlotFrame,
    height: f32,
) -> AnyElement {
    let curve = dynamics_curve(kind, entry);
    let tint = super::node_catalog::kind_tint(kind);
    plot_section(height, node, plots, move |bounds, window| {
        paint_dynamics_plot(bounds, curve, tint, theme::RADIUS_MD, 1., window)
    })
}

pub(super) fn ducker_section(
    settings: moiren_engine::processor::DuckerSettings,
    node: NodeId,
    plots: super::InspectorPlotFrame,
) -> AnyElement {
    plot_section(
        DYNAMICS_INSPECTOR_HEIGHT,
        node,
        plots,
        move |bounds, window| paint_ducker_plot(bounds, &settings, 1., window),
    )
}

fn plot_section(
    height: f32,
    node: NodeId,
    plots: super::InspectorPlotFrame,
    paint: impl Fn(Bounds<Pixels>, &mut Window) + 'static,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(
            host(height)
                .id("dynamics-curve")
                .m(px(theme::SPACE_3))
                .rounded(px(theme::RADIUS_MD))
                .gpui_test_observe()
                .child(
                    canvas(
                        move |bounds, window, _| {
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
pub(super) fn dynamics_curve(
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
pub(super) fn transfer_plot(bounds: Bounds<Pixels>, scale: f32) -> Option<Plot> {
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
pub(super) enum WorkPlot {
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

    pub(super) fn paint(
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
            theme::SIDECHAIN_ACTIVE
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
pub(super) fn paint_dynamics_plot(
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
        let (from, to) = (at(min, min), at(max, max));
        plot::reference(from, to, theme::HAIRLINE, scale.max(0.75), window);
        let threshold = curve.input_threshold_db();
        if (min..=max).contains(&threshold) {
            let x = plot.x_of(threshold, min, max);
            plot::vline(&plot, x, theme::BORDER_STRONG, scale.max(0.75), window);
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

pub(super) fn paint_ducker_plot(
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
            theme::HAIRLINE,
            scale.max(0.75),
            window,
        );
        plot::vline(
            &plot,
            plot.x_of(settings.threshold_db, min, max),
            theme::BORDER_STRONG,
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
            let plots = shell.inspector.plot_layer.read(cx).surface();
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
}
