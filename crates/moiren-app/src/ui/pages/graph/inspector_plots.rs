//! One inspector overlay for live spectrum and dynamics plots. Cached
//! panels publish geometry; frame paints read only current observations.
use super::eq_editor::{EqResponseCache, paint_eq_captions, paint_eq_plot};
use super::*;
use crate::ui::shell::hot::{HotLayerView, HotSurface, MeterTracks};
use crate::ui::widgets::fader::LabelShapes;
use moiren_core::graph::NodeKind;

pub(crate) type InspectorPlotFrame = crate::ui::shared_frame::SharedFrame<MeterTracks>;

/// The inspector's plot hot surface: the cached panel freezes per-frame
/// paint, so the live analyzer trace, the response curve and the dynamics
/// family's attenuation point are painted here, over the plates the panel
/// registered.
pub(crate) struct InspectorPlots {
    shell: WeakEntity<StudioShell>,
    frame: InspectorPlotFrame,
    labels: std::cell::RefCell<LabelShapes>,
    response: std::cell::RefCell<EqResponseCache>,
    /// Test census: how many registered plates this surface has painted. A
    /// layer that sees geometry but paints nothing would otherwise pass every
    /// smoke test silently.
    #[cfg(all(test, feature = "gpui-test"))]
    painted: std::cell::Cell<usize>,
}

impl InspectorPlots {
    pub(crate) fn new(shell: WeakEntity<StudioShell>, frame: InspectorPlotFrame) -> Self {
        Self {
            shell,
            frame,
            labels: Default::default(),
            response: Default::default(),
            #[cfg(all(test, feature = "gpui-test"))]
            painted: Default::default(),
        }
    }

    /// Test-only: plates the cached panel registered this rebuild.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn registered_plots(&self) -> usize {
        self.frame.read().map_or(0, |tracks| tracks.iter().count())
    }

    /// Test-only: plates this surface painted since creation.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn painted_plots(&self) -> usize {
        self.painted.get()
    }
}

pub(crate) type InspectorPlotLayer = HotLayerView<InspectorPlots>;

impl HotSurface for InspectorPlots {
    type Frame = MeterTracks;

    fn pump(&mut self, _: &mut Window, _: &mut App) -> bool {
        // The page's meter layers own the window's frame loop: this layer
        // rides those frames and the control-side poll, like the inspector
        // meter layer.
        false
    }

    fn frame(&self) -> &InspectorPlotFrame {
        &self.frame
    }

    fn paint(
        &self,
        tracks: &MeterTracks,
        _layer: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        shell.update(cx, |shell, cx| {
            let mut labels = self.labels.borrow_mut();
            let mut response = self.response.borrow_mut();
            for (node, bounds, mask) in tracks.iter() {
                let kind = shell.state.read(cx).snapshot.graph.kind_of(node);
                match kind {
                    Some(NodeKind::Eq) => {
                        let selection = shell.inspector.dials.eq_selection;
                        let status = window.with_content_mask(Some(mask), |window| {
                            let state = shell.state.read(cx);
                            paint_eq_plot(bounds, node, state, selection, &mut response, window)
                        });
                        window.with_content_mask(Some(mask), |window| {
                            paint_eq_captions(
                                bounds,
                                &mut labels,
                                status.as_deref(),
                                window,
                                &mut *cx,
                            );
                        });
                    }
                    Some(
                        kind @ (NodeKind::Compressor
                        | NodeKind::Gate
                        | NodeKind::Expander
                        | NodeKind::Limiter),
                    ) => {
                        // The cached transfer curve freezes between panel
                        // rebuilds, so only this layer may place the live
                        // attenuation point, from the reading at paint time.
                        // No reading means no point: never invent a 0 dB dot.
                        let state = shell.state.read(cx);
                        if let Some(reduction_db) = state.node_reductions.reading_db(node)
                            && let Some(entry) = state.snapshot.graph.node(node)
                        {
                            let curve = super::headline::dynamics_curve(kind, entry);
                            let tint = super::node_catalog::kind_tint(kind);
                            window.with_content_mask(Some(mask), |window| {
                                super::headline::paint_dynamics_point(
                                    bounds,
                                    curve,
                                    reduction_db,
                                    tint,
                                    1.0,
                                    window,
                                );
                            });
                        }
                    }
                    Some(NodeKind::Ducker) => {
                        let state = shell.state.read(cx);
                        if let Some(point) = super::headline::ducker_point_db(
                            state.detector_levels.amplitude(node),
                            state.node_reductions.reading_db(node),
                        ) {
                            window.with_content_mask(Some(mask), |window| {
                                super::headline::paint_ducker_point(bounds, point, 1., window);
                            });
                        }
                    }
                    _ => {}
                }
                #[cfg(all(test, feature = "gpui-test"))]
                self.painted.set(self.painted.get() + 1);
            }
        });
    }
}
