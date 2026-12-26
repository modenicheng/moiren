//! UI-side projection of the service runtime state.
//!
//! The service owns audio and publishes [`AppSnapshot`]s; the UI polls them
//! off the audio thread and renders an owned copy. Requests flow back through
//! [`AppHandle`] without ever blocking presentation.
//!
//! Design 23 B removed the selection ledger that once lived here: the
//! candidate graph is the only record of routing intent, Start is
//! [`AppRequest::ApplyGraph`] (the service validates and reports faults on
//! the nodes they name), and device availability is a rendering concern of
//! the row lists, not a start precondition.

use std::sync::Arc;

use crate::service::{
    AppHandle, AppRequest, AppSnapshot, DeviceCatalog, DeviceRow, MixerState, RequestId,
    SessionPhase,
};

/// Whether an endpoint id names one of our own virtual (VAD) endpoints, as
/// identified by the driver host's ownership map — never by display name.
pub(crate) fn is_virtual_endpoint(catalog: &DeviceCatalog, endpoint_id: &str) -> bool {
    catalog.vad_endpoints.values().any(|id| id == endpoint_id)
}

/// Look up one physical device without cloning either direction's catalog.
pub(crate) fn physical_device_row<'a>(
    catalog: &'a DeviceCatalog,
    id: &str,
    input: bool,
) -> Option<&'a DeviceRow> {
    use crate::service::{AudioBackend, physical_device_backend};
    let rows = match physical_device_backend(id) {
        AudioBackend::Asio => &catalog.asio_drivers,
        AudioBackend::Wasapi if is_virtual_endpoint(catalog, id) => return None,
        AudioBackend::Wasapi if input => &catalog.inputs,
        AudioBackend::Wasapi => &catalog.outputs,
    };
    rows.iter().find(|row| row.endpoint_id == id)
}

fn physical_rows<'a>(
    catalog: &'a DeviceCatalog,
    wasapi: &'a [DeviceRow],
) -> impl Iterator<Item = DeviceRow> + 'a {
    wasapi
        .iter()
        .chain(&catalog.asio_drivers)
        .filter(move |row| !is_virtual_endpoint(catalog, &row.endpoint_id))
        .cloned()
}

pub(crate) fn input_rows(catalog: &DeviceCatalog) -> Vec<DeviceRow> {
    physical_rows(catalog, &catalog.inputs).collect()
}

pub(crate) fn output_rows(catalog: &DeviceCatalog) -> Vec<DeviceRow> {
    physical_rows(catalog, &catalog.outputs).collect()
}

/// Startup runs before the UI loop; a concurrent service publish may briefly
/// hold the mailbox. Later UI polls stay nonblocking and retain their last frame.
pub(crate) fn initial_snapshot(handle: &AppHandle) -> anyhow::Result<Arc<AppSnapshot>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(snapshot) = handle.try_snapshot() {
            return Ok(snapshot);
        }
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "service did not publish its initial snapshot"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Why the last control-side attempt failed. Storage stays typed and
/// locale-free; the one translation point is
/// [`crate::ui::presentation::failure_text`] at paint, so a stored failure
/// follows a locale switch without being rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UiFailure {
    /// The service rejected the request outright.
    /// [`crate::service::DispatchError`] is a closed set, stored whole —
    /// never Debug-formatted again.
    Dispatch(crate::service::DispatchError),
    /// Restored audio preferences failed validation.
    /// [`crate::service::AudioConfigError`] is a closed set, stored whole.
    InvalidAudioSettings(crate::service::AudioConfigError),
    /// The edited virtual exports failed validation. The producer hands
    /// free-form prose, not a closed set, so the diagnostic string travels
    /// as data and renders untranslated by design.
    ExportInvalid { reason: String },
}

/// Root gpui entity: owns the service handle and the latest projected state.
/// The text projections and the display-level stale guard live in
/// [`crate::ui::presentation`].
pub struct UiState {
    pub(crate) startup_project: Option<std::sync::Arc<crate::project::ProjectDocument>>,
    pub handle: AppHandle,
    pub snapshot: Arc<AppSnapshot>,
    /// The one meter subscription table for the whole application: the main
    /// window and the tray flyout both pump it with their own visibility, and
    /// the seen-table grace unions the two demands (design 17, data plane).
    pub node_meters: crate::ui::monitoring::NodeMeters,
    /// The spectrum analyzers' subscription table, pumped with the same
    /// visible set as the meters and feeding the graph card's live body.
    pub node_spectra: crate::ui::monitoring::NodeSpectra,
    pub node_reductions: crate::ui::monitoring::NodeReductions,
    pub detector_levels: crate::ui::monitoring::DetectorLevels,
    /// The detector source the engine actually used per visible dynamics
    /// node (design 27, task 44b): the read-only observation behind the
    /// inspector's "Effective source" row.
    pub effective_sources: crate::ui::monitoring::EffectiveSources,
    /// The status bar's runtime statistics — XRUN history and DSP load —
    /// derived here from consecutive observation snapshots so the counters'
    /// deltas turn into one consistent model for the bar and its panels.
    pub(crate) runtime: crate::ui::monitoring::runtime::RuntimeStats,
    pub(crate) monitored_apps: Vec<moiren_engine::node::VirtualEndpointId>,
    pub pending_request: bool,
    /// Test-only ledger of admitted requests, so UI tests can assert what a
    /// press actually sent without a live native session.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) dispatched: Vec<AppRequest>,
    pub(crate) dispatch_error: Option<UiFailure>,
    request_id: Option<RequestId>,
}

impl UiState {
    pub fn new(handle: AppHandle, initial: Arc<AppSnapshot>) -> Self {
        let node_meters = crate::ui::monitoring::NodeMeters::new(handle.clone());
        let node_spectra = crate::ui::monitoring::NodeSpectra::new(handle.clone());
        Self {
            startup_project: initial.loaded_project.clone(),
            handle,
            snapshot: initial,
            node_meters,
            node_spectra,
            node_reductions: Default::default(),
            detector_levels: Default::default(),
            effective_sources: Default::default(),
            runtime: Default::default(),
            monitored_apps: Vec::new(),
            pending_request: false,
            #[cfg(all(test, feature = "gpui-test"))]
            dispatched: Vec::new(),
            dispatch_error: None,
            request_id: None,
        }
    }

    /// Poll the service snapshot. Returns true when the projection changed.
    pub fn poll(&mut self) -> bool {
        let Some(snapshot) = self.handle.try_snapshot() else {
            return false;
        };
        let changed = !Arc::ptr_eq(&self.snapshot, &snapshot);
        if changed {
            self.ingest_runtime(&snapshot);
            self.snapshot = snapshot;
            if self
                .request_id
                .is_some_and(|id| self.snapshot.consumed_request_id >= id)
            {
                self.pending_request = false;
            }
        }
        changed
    }

    /// Feeds the runtime statistics from a freshly drained snapshot: the
    /// observation snapshot reduces to counters here, and the deltas become
    /// events and load figures inside the model. One shared entry point —
    /// only the view extraction below knows about platforms, so the model's
    /// whole surface stays compiled on every one of them.
    fn ingest_runtime(&mut self, snapshot: &AppSnapshot) {
        self.runtime
            .ingest(Self::runtime_view(snapshot), std::time::Instant::now());
    }

    /// The observation snapshot reduced to the runtime counters. `None`
    /// when the session carries no observations — and always off Windows,
    /// where the native backend does not exist.
    #[cfg(windows)]
    fn runtime_view(
        snapshot: &AppSnapshot,
    ) -> Option<crate::ui::monitoring::runtime::ObservationView> {
        use crate::ui::monitoring::runtime::{ObservationView, RenderCounters, StreamCounters};
        let status = snapshot.professional_observations.as_ref()?;
        let streams: Vec<StreamCounters> = status
            .observation
            .streams
            .iter()
            .map(|stream| StreamCounters {
                node: stream.node,
                xruns: stream.xruns,
                native_xruns: stream.native_xruns,
                engine_blocks: stream.engine_blocks,
            })
            .collect();
        // The engine render accounting rides on the master output's pump;
        // the driver callbacks and over-budget windows ride on the same
        // stream for the thread panel.
        let render = status
            .observation
            .streams
            .iter()
            .find(|stream| stream.master && !stream.input)
            .map(|stream| RenderCounters {
                blocks: stream.engine_blocks,
                busy_100ns: stream.engine_busy_100ns,
                peak_block_100ns: stream.engine_peak_block_100ns,
                over_budget: stream.engine_over_budget,
                native_callbacks: stream.native_callbacks,
            });
        let processing = snapshot
            .active_audio_settings
            .as_ref()
            .unwrap_or(&snapshot.audio_settings)
            .processing;
        Some(ObservationView {
            generation: status.generation.0,
            streams,
            render,
            block_frames: processing.block_frames,
            sample_rate: processing.sample_rate,
        })
    }

    #[cfg(not(windows))]
    fn runtime_view(
        _snapshot: &AppSnapshot,
    ) -> Option<crate::ui::monitoring::runtime::ObservationView> {
        None
    }

    pub fn dispatch(&mut self, request: AppRequest) {
        let _ = self.try_dispatch(request);
    }

    /// One channel-strip edit: read the requested strip state from the live
    /// snapshot, apply `change`, and dispatch `SetMixer`. A node that vanished
    /// since the surface was rendered simply skips. Callers own the repaint
    /// notification, because the edited surface differs (mixer page, tray
    /// flyout, inspector editor).
    pub fn edit_mixer(&mut self, id: moiren_core::graph::NodeId, change: impl Fn(&mut MixerState)) {
        if let Some(node) = self.snapshot.graph.node(id) {
            let mut requested = node.mixer;
            change(&mut requested);
            self.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::SetMixer {
                node: id,
                state: requested,
            }));
        }
    }

    pub fn try_dispatch(
        &mut self,
        request: AppRequest,
    ) -> Result<RequestId, crate::service::DispatchError> {
        // Copied before the handle consumes the request: only admitted
        // requests (the `Ok` arm) enter the ledger.
        #[cfg(all(test, feature = "gpui-test"))]
        let dispatched = request.clone();
        match self.handle.try_request_tracked(request) {
            Ok(id) => {
                #[cfg(all(test, feature = "gpui-test"))]
                {
                    self.dispatched.push(dispatched);
                    if self.dispatched.len() > 64 {
                        self.dispatched.remove(0);
                    }
                }
                self.pending_request = true;
                self.request_id = Some(id);
                self.dispatch_error = None;
                Ok(id)
            }
            Err(error) => {
                self.dispatch_error = Some(UiFailure::Dispatch(error.clone()));
                Err(error)
            }
        }
    }

    /// Share the last admitted demand with the tray-only poll after the window closes.
    pub(crate) fn set_monitored_apps(
        &mut self,
        wanted: Vec<moiren_engine::node::VirtualEndpointId>,
    ) {
        if self.monitored_apps != wanted
            && self
                .handle
                .try_request_tracked(AppRequest::SetVadApplicationMonitoring(wanted.clone()))
                .is_ok()
        {
            self.monitored_apps = wanted;
        }
    }

    /// Restore intent before the first Start; persisted profiles do not start audio.
    pub fn restore_preferences(&mut self, preferences: &crate::project::AppPreferences) {
        if let Err(error) = preferences.audio.validate() {
            self.dispatch_error = Some(UiFailure::InvalidAudioSettings(error));
            return;
        }
        let _ = self.try_dispatch(AppRequest::SetAudioConfiguration {
            settings: preferences.audio.clone(),
            profile: preferences.latency_profile,
        });
    }

    /// Start is start-by-graph (design 23 §4.2): the candidate graph is the
    /// whole request, the service is the one place that validates it, and a
    /// rejected graph reports its faults on the nodes they name. There is no
    /// UI-side validation to shadow the service's verdict or to grey the
    /// button over.
    ///
    /// The run model is always-on: there is no stop action, so the toggle can
    /// only (re-)apply the graph while the session is idle or has failed. A
    /// running session ignores it.
    pub fn toggle_transport(&mut self) {
        match self.snapshot.phase {
            SessionPhase::Idle | SessionPhase::Failed => self.dispatch(AppRequest::ApplyGraph),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "state/tests.rs"]
mod tests;
#[cfg(test)]
#[path = "state/transport_tests.rs"]
mod transport_tests;
