//! Shell metering infrastructure and meter-pumping pipeline.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use moiren_engine::meter::signal::ChannelLevel;

use super::*;

/// How long an application meter goes without a published packet before
/// the row shows `—`. Process loopback publishes one window per ~10 ms
/// native packet, so this is ten missed packets — shorter than the
/// engine's 500 ms because a capture owner that stops publishing has
/// exited or lost its target, not merely gone silent.
const APP_METER_STALE_AFTER: Duration = Duration::from_millis(100);

/// One application row's shared display state: the ballistics-smoothed
/// presentation and the clip lamp's latch, keyed by the row meter's id in
/// [`MeteringInfra::application_displays`]. The latch's lifetime belongs
/// here — it survives the row scrolling out of the viewport and only goes
/// away with the row itself (the pruning rule).
pub(crate) struct ApplicationDisplay {
    pub(crate) display: MeterDisplay,
    pub(crate) clips: ClipLatch,
}

impl Default for ApplicationDisplay {
    fn default() -> Self {
        Self {
            display: MeterDisplay::new(APP_METER_STALE_AFTER),
            clips: ClipLatch::default(),
        }
    }
}

/// What one application row paints this pump: the stereo presentation
/// levels (`None` paints `—`) and the two clip lamps. A fixture row maps
/// its static reading straight into this shape; a live row reads its
/// [`MeterDisplay`]. Comparing these per pump is the row's change signal.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct AppMeterView {
    pub(crate) levels: Option<[DisplayLevel; 2]>,
    pub(crate) clips: [bool; 2],
}

/// The metering infrastructure (design 20 §4): the legacy I/O
/// subscription table, the demand sets the pages' canvases register, the
/// frame-demand arbiter, and the observation-node pair the pump keeps.
pub(crate) struct MeteringInfra {
    pub(crate) meters: MeterSubscriptions,
    pub(crate) node_meter_points:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<moiren_core::graph::NodeId>>>,
    /// The visible cards that actually paint a spectrum body. Only these
    /// hold a spectrum subscription, so an Eq card keeping its static
    /// response curve never pays for an FFT nobody draws.
    pub(crate) node_spectrum_points:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<moiren_core::graph::NodeId>>>,
    pub(crate) meter_points: std::rc::Rc<std::cell::Cell<(bool, bool)>>,
    /// One shared display + clip latch per live application row meter,
    /// keyed by the meter's id and pruned to the snapshot's session rows.
    pub(crate) application_displays: BTreeMap<usize, ApplicationDisplay>,
    /// The application rows' last painted projection, in paint order;
    /// capacity is reused across pumps (HC-14).
    pub(crate) application_views: Vec<(usize, AppMeterView)>,
    /// Whether any visible live application row still moves: the
    /// animation-frame demand for the application rows.
    pub(super) application_motion: bool,
    /// The meter ids this pump saw in the snapshot's session rows, for
    /// pruning [`Self::application_displays`]; sorted and deduplicated in
    /// place so membership is a binary search. Kept across pumps and only
    /// cleared (capacity retained), so the pump allocates nothing (HC-14).
    pub(super) application_seen: Vec<usize>,
    /// Why this window currently needs display-rate frames (design 17 Tier
    /// H): sources register while active, and the control-side poll is the
    /// complement.
    pub(super) frame_demand: hot::FrameDemand,
    pub(crate) observation_nodes: Option<(
        crate::service::SessionGeneration,
        moiren_core::graph::NodeId,
        moiren_core::graph::NodeId,
    )>,
}

impl StudioShell {
    /// Whether any observed meter still moves: decaying ballistics, a held
    /// peak marker, fresh readings above the scale bottom, or a spectrum
    /// curve still falling toward its floor all keep the display short of
    /// rest.
    fn meters_in_motion(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        !self.metering.meters.at_rest()
            || !state.node_meters.at_rest()
            || !state.node_spectra.at_rest()
    }

    /// Refresh every meter observation once: reads the latest windows,
    /// advances display ballistics, and reconciles subscriptions with the
    /// current visibility. Called per display frame while
    /// [`Self::frames_wanted`] holds, and from the slower
    /// control-side loops otherwise. Returns whether a display-bearing
    /// reading changed — raw levels, status, or a freshly latched clip;
    /// ballistics motion alone does not, because animation frames (not
    /// notify) carry it.
    pub(crate) fn pump_meters(&mut self, cx: &mut Context<Self>) -> bool {
        // A gesture in flight proves the window is interactive even when the
        // platform's visibility flag is stale (a full occlusion followed by
        // a fast alt-tab can leave it false): the meter updates must not
        // blank out mid-drag, or the readings freeze at the publication
        // cadence.
        let visible = self.frames_eligible(cx) || self.drag_active();
        let points = self.metering.meter_points.get();
        // The legacy monitor meters only display where the strip has no node
        // level topic: a managed strip's meter comes from NodeMeters, and
        // the pre-fader capture tap carries signal even when the fader is
        // muted. Subscribing it for a display nobody sees kept the whole
        // page's frame loop armed forever — the Graph page mounts no such
        // probes and stands down, the Mixer page burned a core.
        let (input_shown, output_shown) = self.legacy_meters_shown(cx, points);
        let meter_changed = self.metering.meters.update_points(
            &self.state.read(cx).snapshot,
            visible && input_shown,
            visible && output_shown,
        );
        let application_meter_changed = self.update_application_meters(cx);
        let node_meter_changed = self.update_node_meters(visible, cx);
        // Re-derive the arbiter's meter demand from the fresh ballistics: the
        // loop continues while anything moves, and the control-side poll
        // takes over the moment everything rests.
        self.metering
            .frame_demand
            .set(hot::METER_MOTION, self.meters_in_motion(cx));
        self.sync_drag_demand();
        meter_changed || application_meter_changed || node_meter_changed
    }

    pub(super) fn application_meters_visible(&self) -> bool {
        self.presentation.visible && self.presentation.workspace == WorkspaceView::Page(Page::Graph)
    }

    /// Refresh the application rows' shared display projection: the visible
    /// live rows are pumped through their [`MeterDisplay`] (fresh window,
    /// ballistics, clip latch), fixture rows project their static reading,
    /// and the display table is pruned to the snapshot's session rows —
    /// visibility-independent, so a scrolled-out row keeps its clip lamp.
    /// Returns whether the projection changed (views, latches, pruning),
    /// the application pump's notify signal. `pub(crate)` for the graph
    /// page tests, which drive the pump directly.
    pub(crate) fn update_application_meters(&mut self, cx: &App) -> bool {
        let visible = self.application_meters_visible();
        let now = Instant::now();
        let preferences = self.preferences.values.meters;
        let metering = &mut self.metering;
        // The views vec persists across pumps (only truncated to this
        // pump's row count below): the slot writes compare against last
        // pump's view, and clearing here would turn every pump into a
        // fresh push — a notify per tick.
        // The seen scratch is cleared here instead: `Vec::clear` keeps its
        // capacity, unlike a `BTreeSet`'s node drop.
        metering.application_seen.clear();
        let mut motion = false;
        let mut changed = false;
        let mut count = 0;
        let snapshot = &self.state.read(cx).snapshot;
        if visible && let Some(frame) = self.graph_view.canvas_frame.read() {
            // Pass one: every meter id the snapshot's session rows carry,
            // whatever the viewport shows. Pruning keys off row membership,
            // never visibility, so a row scrolled out of the viewport keeps
            // its clip lamp until the row itself is gone.
            for node in &frame.world.nodes {
                let Some(device) = node.vad_playback else {
                    continue;
                };
                let Some((_, sessions)) =
                    graph::virtual_apps::sessions(snapshot, device).filter(|(_, sessions)| {
                        Some(sessions.generation) == node.application_generation
                    })
                else {
                    continue;
                };
                for row in &sessions.rows {
                    if let Some(meter) = row.meter.as_ref() {
                        metering.application_seen.push(meter.id());
                    }
                }
            }
            metering.application_seen.sort_unstable();
            metering.application_seen.dedup();
            let viewport = frame.viewport();
            // Pass two: the rows the canvas actually paints, each pumped
            // once.
            for (node, layout) in frame.world.nodes.iter().zip(&frame.nodes) {
                let Some(device) = node.vad_playback else {
                    continue;
                };
                let list = layout.application_list();
                if !list.intersects(&viewport) {
                    continue;
                }
                let Some((_, sessions)) =
                    graph::virtual_apps::sessions(snapshot, device).filter(|(_, sessions)| {
                        Some(sessions.generation) == node.application_generation
                    })
                else {
                    continue;
                };
                let scroll = frame.scroll_for(node);
                let rows = node.application_rows.len();
                for (position, &index) in node.application_rows.iter().enumerate() {
                    let row = layout.application_row(rows, position, scroll);
                    if !row.bounds.intersects(&list) || !row.bounds.intersects(&viewport) {
                        continue;
                    }
                    let Some(meter) = sessions.rows.get(index).and_then(|row| row.meter.as_ref())
                    else {
                        continue;
                    };
                    let id = meter.id();
                    let view = if meter.is_live() {
                        let entry = metering.application_displays.entry(id).or_default();
                        entry.display.set_preferences(preferences);
                        let present = meter.read();
                        match present {
                            Some(window) => {
                                let levels = [
                                    ChannelLevel {
                                        peak: window.levels[0].peak,
                                        rms: window.levels[0].rms,
                                    },
                                    ChannelLevel {
                                        peak: window.levels[1].peak,
                                        rms: window.levels[1].rms,
                                    },
                                ];
                                // The sequence fence lives inside `observe`:
                                // a republished window is refused there, not
                                // double-counted here.
                                entry.display.observe(
                                    window.sequence,
                                    true,
                                    &levels,
                                    window.window,
                                    now,
                                );
                            }
                            None => entry.display.drop_source(),
                        }
                        entry.display.poll(now, present.is_some());
                        // Only a freshly published window may latch a clip —
                        // the node table's rule: observing the persisted
                        // reading between windows would re-latch a manually
                        // reset lamp while the stream stalls.
                        if entry.display.took_window()
                            && let Some(raw) = entry.display.raw_levels()
                        {
                            changed |= entry.clips.observe(raw.len(), |index| raw[index].peak, now);
                        }
                        motion |= !entry.display.at_rest();
                        AppMeterView {
                            levels: entry
                                .display
                                .levels()
                                .and_then(|levels| <&[DisplayLevel; 2]>::try_from(levels).ok())
                                .copied(),
                            clips: [
                                entry.clips.clips().first().copied().unwrap_or(false),
                                entry.clips.clips().get(1).copied().unwrap_or(false),
                            ],
                        }
                    } else {
                        // Fixture: paint the static reading directly and
                        // never enter the display table. Screenshots must be
                        // deterministic, and `from_levels` publishes exactly
                        // one window whose first ingest would only cover a
                        // sliver of the integrator and never rest.
                        meter.read().map_or(
                            AppMeterView {
                                levels: None,
                                clips: [false; 2],
                            },
                            |window| AppMeterView {
                                levels: Some(window.levels.map(|level| DisplayLevel {
                                    bar: level.peak,
                                    marker: level.peak,
                                    rms: level.rms,
                                })),
                                clips: [window.levels[0].clip, window.levels[1].clip],
                            },
                        )
                    };
                    // Slot `count` is this pump's row position: the vec
                    // persists across pumps, so the write compares against
                    // last pump's view in the same slot (HC-14: capacity
                    // reused, no per-pump clear).
                    if let Some(existing) = metering.application_views.get_mut(count) {
                        changed |= existing.1 != view;
                        *existing = (id, view);
                    } else {
                        metering.application_views.push((id, view));
                        changed = true;
                    }
                    count += 1;
                }
            }
            // Prune the displays whose meter left the snapshot's session
            // rows (the seen set above covers hidden rows too). A changed
            // latch set is a display-bearing change like any other.
            let before = metering.application_displays.len();
            metering
                .application_displays
                .retain(|id, _| metering.application_seen.binary_search(id).is_ok());
            changed |= metering.application_displays.len() != before;
        }
        changed |= metering.application_views.len() != count;
        metering.application_views.truncate(count);
        metering.application_motion = motion;
        changed
    }

    /// Re-derive the gesture demand source from the in-flight graph
    /// gestures. Called from the pump and at gesture boundaries: the
    /// mouse-down handlers must arm the loop immediately, not at the next
    /// control poll.
    pub(crate) fn sync_drag_demand(&mut self) {
        self.metering
            .frame_demand
            .set(hot::DRAG, self.drag_active());
    }

    /// Whether the legacy input/output monitor meters actually display: their
    /// probe is mounted on screen AND the strip's node level topic is
    /// missing, so the meter paint falls back to the legacy reading. A
    /// managed strip renders from NodeMeters alone.
    fn legacy_meters_shown(&self, cx: &App, points: (bool, bool)) -> (bool, bool) {
        let managed = |id: moiren_core::graph::NodeId| {
            self.state
                .read(cx)
                .snapshot
                .signal_topics
                .node_levels
                .contains_key(&id)
        };
        match self.metering.observation_nodes {
            Some((_, source, sink)) => (points.0 && !managed(source), points.1 && !managed(sink)),
            None => (false, false),
        }
    }

    pub(crate) fn refresh_observation_nodes(&mut self, cx: &App) {
        use moiren_core::graph::NodeKind;
        let before = self.metering.observation_nodes;
        let snapshot = &self.state.read(cx).snapshot;
        if snapshot.phase != SessionPhase::Running
            || self
                .metering
                .observation_nodes
                .is_some_and(|(generation, _, _)| generation != snapshot.generation)
        {
            self.metering.observation_nodes = None;
        }
        let graph = &snapshot.graph;
        if snapshot.phase == SessionPhase::Running {
            let source = graph
                .node_of_kind(NodeKind::Source)
                .map(|(node, _)| node.id());
            let sink = graph
                .node_of_kind(NodeKind::Sink)
                .map(|(node, _)| node.id());
            self.metering.observation_nodes = source
                .zip(sink)
                .map(|(source, sink)| (snapshot.generation, source, sink));
        }
        if before != self.metering.observation_nodes {
            // The probe flags belonged to the previous owners' canvases,
            // which mount only while eligible. The new owners re-register on
            // their rebuild in this same layout pass — eligibility rides in
            // their strip keys — so clearing here leaves no stale window.
            self.metering.meter_points.set((false, false));
        }
    }
}
