//! The inspector's runtime-observation sampling (issue #118) and the metering
//! demand pump that feeds it: which nodes' meters, spectra and reductions are
//! demanded by the visible surfaces, and how the inspector's cached readout
//! re-keys on the samples. Sunk here from the mixer page (pump) and the graph
//! page's node inspector (snapshot model) so pages consume them like any
//! other monitoring surface instead of reaching across each other.

use gpui_kit::Context;
use moiren_core::graph::NodeId;
use moiren_engine::processor::EffectiveSource;

use super::MeterStatus;
use crate::service::DynamicsProcessor;
use crate::ui::inspector::InspectorSection;
use crate::ui::pages::Page;
use crate::ui::presentation::dbfs_text;
use crate::ui::shell::StudioShell;

/// The inspector's runtime-observation readout, sampled for the cache key
/// (issue #118). The status transitions are discrete and re-key immediately;
/// the Peak/RMS texts move with the ballistics at the meter frame rate, so
/// they re-key on the sampling cadence instead — keying the raw display
/// levels would rebuild the whole cached inspector panel per display frame.
/// The snapshot stores the formatted texts because those are exactly what a
/// viewer can see: two readings that spell the same text never wake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObservationSnapshot {
    pub(crate) status: MeterStatus,
    pub(crate) texts: Vec<String>,
    /// The detector source the engine last used for the selected dynamics
    /// node (design 27, task 44b), or `None` without a recent publication.
    /// A discrete observation, keyed in full: every change is a visible
    /// change to the inspector's "Effective source" row.
    pub(crate) effective_source: Option<EffectiveSource>,
}

pub(crate) fn observation_snapshot(
    meters: &super::NodeMeters,
    node: moiren_core::graph::NodeId,
    effective_source: Option<EffectiveSource>,
) -> ObservationSnapshot {
    let texts = meters
        .channel_levels(node)
        .map(|levels| {
            levels
                .iter()
                .flat_map(|level| [dbfs_text(level.marker), dbfs_text(level.rms)])
                .collect()
        })
        .unwrap_or_default();
    ObservationSnapshot {
        status: meters.status(node),
        texts,
        effective_source,
    }
}

/// How often the observation texts are re-sampled into the inspector key.
/// Text readouts need no more than a few refreshes a second, and every
/// re-key rebuilds the cached inspector panel.
pub(crate) const OBSERVATION_SAMPLE_CADENCE: std::time::Duration =
    std::time::Duration::from_millis(200);

impl StudioShell {
    pub(crate) fn update_node_meters(&mut self, visible: bool, cx: &mut Context<Self>) -> bool {
        // The node inspector is the only inspector that renders meter
        // tracks, and it shows the selected node's own meters (sidebar's
        // `page_inspector`). The selection contract is one across Graph,
        // Mixer and Matrix, so the Matrix node inspector paints the same
        // level table; the Matrix route view and the Devices page mount no
        // meter surface at all, so a selection carried there must not keep
        // the node's level topic demanded. `visible` alone proves a frame
        // gate (`StudioShell::page_has_live_surface`) or a graph gesture,
        // not that the current page's inspector paints the node.
        let (strip_open, observation_open, parameters_open, sidechain_open) = {
            let inspector = self.inspector.read(cx);
            (
                inspector.section_open(InspectorSection::ChannelStrip),
                inspector.section_open(InspectorSection::RuntimeObservation),
                inspector.section_open(InspectorSection::NodeParameters),
                inspector.section_open(InspectorSection::Sidechain),
            )
        };
        let selected = self
            .selection
            .node
            .filter(|_| {
                visible
                    && self.chrome.inspector_open
                    && self.selection.route.is_none()
                    && matches!(
                        self.presentation.page(),
                        Page::Graph | Page::Mixer | Page::Matrix
                    )
            })
            .and_then(|id| self.state.read(cx).snapshot.graph.node(id));
        let inspector_selected = selected
            .filter(|_| strip_open || observation_open)
            .map(|node| node.id);
        // Parameter plots remain live even when the card is offscreen or
        // the mixer has replaced the graph. The EQ and the SpectrumAnalyzer
        // are the two kinds whose plots need an FFT.
        let parameters = selected.filter(|_| parameters_open);
        let ducker = parameters
            .filter(|node| node.builtin.ducker().is_some())
            .map(|node| node.id);
        // The sidechain section's "Effective source" row reads the engine's
        // observation of the selected dynamics node (never the request), so
        // its topic is demanded only while that section is open — and only
        // for the four kinds that mount the section (the Ducker has no
        // source choice and keeps its own controls).
        let sidechain = selected
            .filter(|_| sidechain_open)
            .filter(|node| {
                self.state
                    .read(cx)
                    .snapshot
                    .graph
                    .graph
                    .get_node(node.id)
                    .is_ok_and(|logical| {
                        DynamicsProcessor::of_kind(logical.kind())
                            .is_some_and(|processor| processor != DynamicsProcessor::Ducker)
                    })
            })
            .map(|node| node.id);
        // The sidebar can scroll independently. Do not keep a transform
        // running for a selected EQ or spectrum analyzer whose entire plot is
        // clipped away.
        let spectrum_inspector = parameters
            .filter(|node| node.builtin.eq().is_some() || node.builtin.spectrum().is_some())
            .map(|node| node.id)
            .filter(|id| {
                self.inspector.read(cx).plots.read().is_some_and(|tracks| {
                    tracks.iter().any(|(owner, bounds, mask)| {
                        owner == *id && bounds.intersects(&mask.bounds)
                    })
                })
            });
        let inspector_node = parameters.map(|node| node.id);
        let preferences = self.preferences.values.meters;
        let graph_visible = visible
            && self.presentation.workspace == crate::ui::pages::WorkspaceView::Page(Page::Graph);
        // The observation readout re-keys on status transitions immediately:
        // capture the pre-poll status so a transition inside the update
        // below can be told apart from an unchanged one (issue #118).
        let observed_node = inspector_selected.filter(|_| observation_open);
        let observation_status_before =
            observed_node.map(|node| self.state.read(cx).node_meters.status(node));
        let changed = self.state.update(cx, |state, _| {
            state.node_meters.set_preferences(preferences);

            // Borrow the registered set straight through: the pump runs at
            // display and poll cadence, and cloning it here would allocate
            // on every one of those ticks (HC-14). The selected node rides
            // the same iterator instead of being inserted into the
            // registration set, which belongs to the canvases alone.
            if visible {
                let points = self.metering.node_meter_points.borrow();
                let spectrum_points = self.metering.node_spectrum_points.borrow();
                let meters = state.node_meters.update(
                    &state.snapshot,
                    points.iter().copied().chain(inspector_selected),
                );
                let cards = points.iter().copied().filter(|_| graph_visible);
                // The Ducker numeric peak is a separate meter. Card dots only
                // use the atomic work point, not this block maximum.
                let detectors = state.detector_levels.update(&state.snapshot, ducker);
                let spectra = state.node_spectra.update(
                    &state.snapshot,
                    spectrum_points
                        .iter()
                        .copied()
                        .filter(|_| graph_visible)
                        .chain(spectrum_inspector),
                );
                let reduction = state
                    .node_reductions
                    .update(&state.snapshot, cards.chain(inspector_node));
                let sources = state.effective_sources.update(&state.snapshot, sidechain);
                meters || spectra || reduction || detectors || sources
            } else {
                // Nothing is registered and the inspector demand (above)
                // cannot exist without visibility: release everything.
                let meters = state.node_meters.update(&state.snapshot, []);
                let spectra = state.node_spectra.update(&state.snapshot, []);
                let reduction = state.node_reductions.update(&state.snapshot, []);
                let detectors = state.detector_levels.update(&state.snapshot, []);
                let sources = state.effective_sources.update(&state.snapshot, []);
                meters || spectra || reduction || detectors || sources
            }
        });
        self.sample_inspector_observation(
            observed_node.or(ducker).or(sidechain),
            observation_status_before,
            (ducker.is_some(), observed_node.is_some()),
            cx,
        );
        changed
    }

    /// Re-sample the inspector's runtime-observation readout (issue #118):
    /// the metering path updates `node_meters` without notifying the shell,
    /// so the cached inspector panel would freeze the texts it was built
    /// with. A status transition re-keys immediately (discrete, rare); the
    /// Peak/RMS texts re-key on [`OBSERVATION_SAMPLE_CADENCE`] because they
    /// move at the meter frame rate and every re-key rebuilds the panel.
    /// The effective detector source rides the snapshot the same way a
    /// status does: keyed in full, re-keyed the moment it changes. The
    /// Peak/RMS texts ride the key only while the observation section shows
    /// them: a Ducker's readouts or a sidechain section alone must not
    /// rebuild the panel on the text cadence for meters nobody sees.
    fn sample_inspector_observation(
        &mut self,
        node: Option<NodeId>,
        status_before: Option<MeterStatus>,
        readouts: (bool, bool),
        cx: &mut Context<Self>,
    ) {
        let (ducker, meters_shown) = readouts;
        let Some(node) = node else {
            // The demand is gone (inspector closed, page switch, selection
            // dropped, node deleted): drop the snapshot so the next demand
            // samples immediately instead of inheriting another node's
            // texts. No notify — nothing displays the snapshot, and the key
            // fields that ended the demand already rebuilt the panel.
            self.inspector.update(cx, |inspector, _| {
                inspector.observation = None;
                inspector.observation_sampled = None;
            });
            return;
        };
        let status_now = self.state.read(cx).node_meters.status(node);
        let status_changed = status_before.is_some_and(|before| before != status_now);
        // The effective source is a discrete observation too: a change
        // (including the reading arriving or lapsing) re-keys at once, like
        // a status transition, not on the text cadence.
        let source_now = self.state.read(cx).effective_sources.reading(node);
        let source_changed = self
            .inspector
            .read(cx)
            .observation
            .as_ref()
            .map(|snapshot| snapshot.effective_source)
            != Some(source_now);
        let now = std::time::Instant::now();
        // A first sample for this node (fresh selection) is due at once;
        // otherwise the texts follow the cadence.
        let due = match self.inspector.read(cx).observation_sampled {
            None => true,
            Some((sampled_node, sampled_at)) => {
                sampled_node != node || now.duration_since(sampled_at) >= OBSERVATION_SAMPLE_CADENCE
            }
        };
        if !status_changed && !source_changed && !due {
            return;
        }
        let state = self.state.read(cx);
        let mut snapshot = observation_snapshot(&state.node_meters, node, source_now);
        if !meters_shown {
            snapshot.texts.clear();
        }
        if ducker {
            snapshot.texts.push(
                state
                    .node_reductions
                    .reading_db(node)
                    .map_or_else(|| "—".into(), |db| format!("{db:.1} dB")),
            );
            snapshot.texts.push(
                state
                    .detector_levels
                    .amplitude(node)
                    .map_or_else(|| "—".into(), dbfs_text),
            );
        }
        let changed = self.inspector.update(cx, |inspector, _| {
            inspector.observation_sampled = Some((node, now));
            if inspector.observation.as_ref() != Some(&snapshot) {
                inspector.observation = Some(snapshot);
                true
            } else {
                false
            }
        });
        if changed {
            cx.notify();
        }
    }
}
