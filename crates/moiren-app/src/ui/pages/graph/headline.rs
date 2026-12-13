//! Dynamics transfer curves and fixed-depth ducker time envelope.

use super::graph_canvas::curves::DynamicsCurve;
use super::*;
use crate::ui::theme;
use crate::ui::widgets::plot::{self, Plot, XAxis};
use gpui_kit::{AnyElement, Bounds, Hsla, Pixels, Window, canvas, point, px, size};
use moiren_core::graph::NodeId;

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
        paint_dynamics_plot(bounds, curve, tint, theme::RADIUS_MD, None, 1., window)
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

/// The attenuation marker's window point: the threshold column, the
/// published reduction below the 1:1 line, pinned to the plot's floor when
/// the reading runs past the axis. Shared by the inspector paint and the
/// card's hot-layer dot so both place it identically.
pub(super) fn attenuation_marker(
    curve: &DynamicsCurve,
    reduction_db: f32,
    plot: &Plot,
) -> (f32, f32) {
    let (min, max) = curve.plot_range();
    let (x, y) = curve.attenuation_point_db(f64::from(reduction_db));
    (
        plot.x_of(x, min, max),
        plot.y_of(y.clamp(min, max), min, max),
    )
}

/// Both live layers draw over the cached transfer curve. A missing reading
/// means no point at all — never a substituted 0 dB.
pub(super) fn paint_dynamics_point(
    bounds: Bounds<Pixels>,
    curve: DynamicsCurve,
    reduction_db: f32,
    tint: Hsla,
    scale: f32,
    window: &mut Window,
) {
    let Some(plot) = transfer_plot(bounds, scale) else {
        return;
    };
    let marker = attenuation_marker(&curve, reduction_db, &plot);
    plot::clip(&plot, window, |window| {
        plot::work_point(marker, tint, scale, window);
    });
}

/// The static transfer curve at detail scale, painted through the shared
/// plotting language: the plate, unity reference, threshold rule and the
/// transfer stroke in the kind's tint. `reduction_db` is the node's fresh
/// published attenuation; `None` paints the curve alone (no invented dot).
/// A cached canvas must always pass `None`: the live dot belongs to the
/// inspector's plot layer, which repaints it every frame.
pub(super) fn paint_dynamics_plot(
    bounds: Bounds<Pixels>,
    curve: DynamicsCurve,
    tint: Hsla,
    radius: f32,
    reduction_db: Option<f32>,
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
        if let Some(reduction_db) = reduction_db {
            let marker = attenuation_marker(&curve, reduction_db, &plot);
            plot::work_point(marker, tint, scale, window);
        }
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

/// The Ducker publishes both axes: sidechain peak and actual gain reduction.
pub(super) fn ducker_point_db(
    amplitude: Option<f32>,
    reduction: Option<f32>,
) -> Option<(f64, f64)> {
    let (min, max) = DUCKER_RANGE;
    Some((
        (20. * f64::from(amplitude?).log10()).clamp(min, max),
        -f64::from(reduction?).clamp(0., -min),
    ))
}

pub(super) fn paint_ducker_point(
    bounds: Bounds<Pixels>,
    (db, gain): (f64, f64),
    scale: f32,
    window: &mut Window,
) {
    let Some(plot) = transfer_plot(bounds, scale) else {
        return;
    };
    let (min, max) = DUCKER_RANGE;
    let center = (plot.x_of(db, min, max), plot.y_of(gain, min, max));
    plot::clip(&plot, window, |window| {
        plot::work_point(center, theme::SIDECHAIN_ACTIVE, scale, window)
    });
}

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
    use super::{attenuation_marker, transfer_plot};
    use crate::service::{AppRequest, GraphEdit};
    use crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve;
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell, wait_for};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, point, px, size};
    use moiren_core::graph::NodeKind;
    use std::time::Duration;

    /// The live work point keeps the threshold column and descends by the
    /// reading, so the inspector dot is the published attenuation and not a
    /// substituted level.
    #[test]
    fn the_work_point_follows_the_reading_and_keeps_the_threshold_column() {
        let curve = DynamicsCurve::compressor(&Default::default());
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(200.)));
        let plot = transfer_plot(bounds, 1.0).expect("a non-empty plate");
        let light = attenuation_marker(&curve, 3.0, &plot);
        let heavy = attenuation_marker(&curve, 9.0, &plot);
        assert_eq!(light.0, heavy.0, "the marker keeps the threshold column");
        assert!(heavy.1 > light.1, "more attenuation paints lower");
        assert!(
            light.1 >= plot.top() && heavy.1 <= plot.top() + plot.height(),
            "the marker stays on the plate"
        );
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
    fn ducker_dot_requires_both_observations() {
        use super::ducker_point_db;
        assert!(ducker_point_db(None, Some(1.)).is_none());
        assert!(ducker_point_db(Some(0.1), None).is_none());
        let (x, y) = ducker_point_db(Some(0.1), Some(7.)).unwrap();
        assert!((x + 20.).abs() < 1e-5);
        assert_eq!(y, -7.);
        assert_eq!(
            ducker_point_db(Some(0.), Some(0.)),
            Some((DUCKER_RANGE.0, 0.))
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
