//! Windows VAD transport adapter.
//!
//! The adapter owns the control session and keeps endpoint lifetimes separate
//! from native client lifetimes. A raw PDO may be Present while no client has
//! opened a stream; that is an idle, usable state, not a transport failure.

use super::endpoint_name::{
    NAME_READ_IN_FLIGHT, NameObserver, NameRefresh, ObserverClock, VadEndpointNameObservation,
    VadEndpointNameTarget, WindowsEndpointNameReader, WindowsObserverClock,
};
use super::{
    Channels, ClientError, ControlClient, DeviceInterface, Intent, PcmCompletion,
    PcmMicrophoneBridge, PcmOwner, PcmPlaybackBridge, PcmTicket, PdoState, ResidualPcm,
    StableEndpointId, StreamState, discover_present_interfaces,
};
use crate::virtual_owner::{
    BoundaryProbe, PreparedVirtualMicrophone, PreparedVirtualPlayback, VirtualBoundaryProvider,
    VirtualBoundaryRequest, VirtualResourceSession,
};
use moiren_engine::{
    boundary::{AudioReader, AudioWriter, audio_bridge},
    host::{BackendError, CancellationToken, OwnerStatus},
    node::VirtualEndpointId,
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const REMOVE_TIMEOUT: Duration = Duration::from_secs(15);
const PCM_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
/// Worker-side retire bound: cancel, collect what a healthy driver returns
/// within two packet periods, then detach the rest. A driver holding
/// cancelled requests through its own gate cycle (the 2026-10-23 night1
/// outage) must not freeze the only thread pumping this endpoint.
const PCM_RETIRE_QUICK_DRAIN: Duration = Duration::from_millis(20);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

mod input_capture;
mod lifecycle;
mod output_capture;
mod pcm_worker;
mod telemetry;
mod transport;
pub use input_capture::{
    VadInputCaptureArtifact, VadInputCaptureHandle, VadInputCaptureIdentity, VadInputCapturePacket,
};
use lifecycle::{Admission, ExportSpec, ExportView, Lifecycle};
pub use output_capture::{
    VadOutputCaptureArtifact, VadOutputCaptureHandle, VadOutputCaptureIdentity,
    VadOutputCapturePacket,
};
use telemetry::PcmTelemetry;
pub use telemetry::{PublicationIdentity, PublicationSnapshot, VadPcmTelemetrySnapshot};

/// Result of a control-side identity CREATE. Readiness comes from a later observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadExportCreateStatus {
    Accepted,
    /// The driver confirmed no new resource was created while an earlier owner retires.
    Deferred,
}

/// Distinguishes current provider measurements from values retained after a
/// failed QUERY. The app service uses this only to avoid relabeling evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadExportDiagnosticProvenance {
    Fresh,
    CachedAfterQueryFailure,
}

/// Control-plane state for one VAD export.
///
/// This is a detached snapshot: callers may retain it without holding the
/// provider lock, and a missing snapshot means that CREATE is still uncertain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VadExportObservation {
    pub endpoint_id: VirtualEndpointId,
    pub spec_name: String,
    pub intent: Intent,
    pub channels: Channels,
    pub allow_default: bool,
    pub snapshot: Option<super::EndpointSnapshot>,
    /// The retained terminal stamp was read through a direct driver QUERY.
    pub removed_via_query: bool,
    pub removing: bool,
    pub transport_prepared: bool,
    pub telemetry: Option<VadPcmTelemetrySnapshot>,
    pub error: Option<String>,
    pub diagnostic_provenance: VadExportDiagnosticProvenance,
}

impl From<ExportView> for VadExportObservation {
    fn from(view: ExportView) -> Self {
        let ExportView {
            spec,
            snapshot,
            removed_via_query,
            removing,
            transport_prepared,
            telemetry,
            error,
            diagnostic_provenance,
            ..
        } = view;
        Self {
            endpoint_id: spec.id,
            spec_name: spec.name,
            intent: spec.intent,
            channels: spec.channels,
            allow_default: spec.allow_default,
            snapshot,
            removed_via_query,
            removing,
            transport_prepared,
            telemetry,
            error,
            diagnostic_provenance,
        }
    }
}

impl VadExportObservation {
    fn confirms_name(&self, name: &VadEndpointNameObservation) -> bool {
        self.endpoint_id == name.endpoint_id
            && !self.removing
            && self.error.is_none()
            && self.diagnostic_provenance == VadExportDiagnosticProvenance::Fresh
            && self.snapshot.is_some_and(|snapshot| {
                snapshot.state() == PdoState::Present
                    && name.native_identity
                        == [
                            snapshot.pdo_token().get(),
                            snapshot.session_epoch(),
                            snapshot.endpoint_generation(),
                        ]
            })
    }
}

fn poll_after_name_read(
    read: impl FnOnce() -> Vec<VadEndpointNameObservation>,
    poll: impl FnOnce() -> Vec<VadExportObservation>,
) -> (Vec<VadExportObservation>, Vec<VadEndpointNameObservation>) {
    let mut names = read();
    let views = poll();
    names.retain(|name| views.iter().any(|view| view.confirms_name(name)));
    (views, names)
}

#[derive(Clone, Copy)]
struct TransportEndpoint {
    snapshot: super::EndpointSnapshot,
}

/// One driver file object shared by lifecycle jobs and Engine PCM workers.
/// Native operations belong on control workers. `set_active_revision` only
/// invalidates atomic admission and is safe on the app service pump.
pub struct WindowsVadProvider {
    state: Arc<Mutex<Lifecycle<ControlClient>>>,
    admission: Arc<Admission>,
    name_observer: Mutex<NameObserver>,
    name_refresh: Mutex<NameRefresh>,
    name_reader: WindowsEndpointNameReader,
    name_clock: WindowsObserverClock,
    input_capture: Option<Arc<input_capture::CaptureShared>>,
    output_capture: Option<Arc<output_capture::CaptureShared>>,
}

/// Detached capture handles share neither native ownership nor audio admission.
pub type VadCaptureProvider = (
    Arc<WindowsVadProvider>,
    Option<VadInputCaptureHandle>,
    Option<VadOutputCaptureHandle>,
);

impl WindowsVadProvider {
    pub fn discover() -> Result<Arc<Self>, BackendError> {
        Self::discover_configured(None)
    }

    /// One explicit Playback/Source diagnostic; the returned handle owns no
    /// provider/control reference. All native IO still uses this one provider.
    pub fn discover_with_input_capture(
        endpoint: VirtualEndpointId,
        frames: u32,
    ) -> Result<(Arc<Self>, VadInputCaptureHandle), BackendError> {
        let (capture, handle) = input_capture::CaptureShared::new(endpoint, frames)?;
        Ok((Self::discover_configured(Some(capture))?, handle))
    }

    fn discover_configured(
        capture: Option<Arc<input_capture::CaptureShared>>,
    ) -> Result<Arc<Self>, BackendError> {
        let interfaces = discover_present_interfaces()
            .map_err(|error| BackendError::ResourceUnavailable(error.to_string()))?;
        let mut last_error = None;
        for interface in interfaces {
            match Self::from_interface_configured(&interface, capture.clone()) {
                Ok(provider) => return Ok(provider),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            BackendError::ResourceUnavailable("no present Moiren VAD control interface".into())
        }))
    }

    pub fn from_interface(interface: &DeviceInterface) -> Result<Arc<Self>, BackendError> {
        Self::from_interface_configured(interface, None)
    }

    /// Explicit bounded Playback evidence on the caller's selected control root.
    /// Capture preparation rejects invalid budgets before any native connection.
    pub fn from_interface_with_input_capture(
        interface: &DeviceInterface,
        endpoint: VirtualEndpointId,
        frames: u32,
    ) -> Result<(Arc<Self>, VadInputCaptureHandle), BackendError> {
        Self::with_input_capture(endpoint, frames, |capture| {
            Self::from_interface_configured(interface, Some(capture))
        })
    }

    fn with_input_capture(
        endpoint: VirtualEndpointId,
        frames: u32,
        connect: impl FnOnce(Arc<input_capture::CaptureShared>) -> Result<Arc<Self>, BackendError>,
    ) -> Result<(Arc<Self>, VadInputCaptureHandle), BackendError> {
        let (capture, handle) = input_capture::CaptureShared::new(endpoint, frames)?;
        Ok((connect(capture)?, handle))
    }

    /// Reserve either bounded diagnostic independently before native connection.
    /// Both directions still use the caller's one selected control root.
    pub fn from_interface_with_captures(
        interface: &DeviceInterface,
        input: Option<(VirtualEndpointId, u32)>,
        output: Option<(VirtualEndpointId, u32)>,
    ) -> Result<VadCaptureProvider, BackendError> {
        Self::with_captures(input, output, |input, output| {
            Self::from_interface_captures(interface, input, output)
        })
    }

    fn with_captures(
        input: Option<(VirtualEndpointId, u32)>,
        output: Option<(VirtualEndpointId, u32)>,
        connect: impl FnOnce(
            Option<Arc<input_capture::CaptureShared>>,
            Option<Arc<output_capture::CaptureShared>>,
        ) -> Result<Arc<Self>, BackendError>,
    ) -> Result<VadCaptureProvider, BackendError> {
        let (input, input_handle) = match input {
            Some((id, frames)) => {
                let (capture, handle) = input_capture::CaptureShared::new(id, frames)?;
                (Some(capture), Some(handle))
            }
            None => (None, None),
        };
        let (output, output_handle) = match output {
            Some((id, frames)) => {
                let (capture, handle) = output_capture::CaptureShared::new(id, frames)?;
                (Some(capture), Some(handle))
            }
            None => (None, None),
        };
        Ok((connect(input, output)?, input_handle, output_handle))
    }

    fn from_interface_configured(
        interface: &DeviceInterface,
        input_capture: Option<Arc<input_capture::CaptureShared>>,
    ) -> Result<Arc<Self>, BackendError> {
        Self::from_interface_captures(interface, input_capture, None)
    }

    fn from_interface_captures(
        interface: &DeviceInterface,
        input_capture: Option<Arc<input_capture::CaptureShared>>,
        output_capture: Option<Arc<output_capture::CaptureShared>>,
    ) -> Result<Arc<Self>, BackendError> {
        let control = ControlClient::connect(interface).map_err(client_error)?;
        control
            .capabilities()
            .require_pcm()
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
        Ok(Arc::new(Self {
            state: Arc::new(Mutex::new(Lifecycle::new(control))),
            admission: Arc::new(Admission::new()),
            name_observer: Mutex::new(NameObserver::default()),
            name_refresh: Mutex::new(NameRefresh::default()),
            name_reader: WindowsEndpointNameReader::new(interface.clone()),
            name_clock: WindowsObserverClock::new(),
            input_capture,
            output_capture,
        }))
    }

    /// Invalidate every outstanding gate dispatch before changing owner,
    /// configuration or confirmed revision. This never performs native IO.
    pub fn set_active_revision(&self, revision: Option<u64>) -> u64 {
        self.admission.set(revision)
    }

    pub fn create_export(
        &self,
        id: VirtualEndpointId,
        intent: Intent,
        channels: Channels,
        name: &str,
        allow_default: bool,
    ) -> Result<(), BackendError> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .create(ExportSpec {
                id,
                intent,
                channels,
                name: name.into(),
                allow_default,
            })
    }

    /// Opt-in establishment takes the fresh-allocation token, not an ID parsed
    /// from a project. Keep the token on failure; never regenerate to retry IO.
    pub fn establish_export(
        &self,
        identity: &super::NewEndpointIdentity,
        intent: Intent,
        channels: Channels,
        name: &str,
        allow_default: bool,
    ) -> Result<VadExportCreateStatus, BackendError> {
        self.create_export_identity(
            identity.endpoint_id(),
            intent,
            channels,
            name,
            allow_default,
            super::PublicationMode::EstablishNew,
        )
    }

    /// Existing/project-loaded IDs and rename recreations never authorize a
    /// fresh machine identity, even when driver storage is absent.
    pub fn reopen_export(
        &self,
        id: VirtualEndpointId,
        intent: Intent,
        channels: Channels,
        name: &str,
        allow_default: bool,
    ) -> Result<VadExportCreateStatus, BackendError> {
        self.create_export_identity(
            id,
            intent,
            channels,
            name,
            allow_default,
            super::PublicationMode::ReopenOrAdopt,
        )
    }

    fn create_export_identity(
        &self,
        id: VirtualEndpointId,
        intent: Intent,
        channels: Channels,
        name: &str,
        allow_default: bool,
        mode: super::PublicationMode,
    ) -> Result<VadExportCreateStatus, BackendError> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .create_identity(
                ExportSpec {
                    id,
                    intent,
                    channels,
                    name: name.into(),
                    allow_default,
                },
                mode,
            )
    }

    /// Poll actual driver state, retaining uncertain/removing records. Call
    /// only from the lifecycle worker, never the service pump or Engine render.
    pub fn export_observations(&self) -> Vec<VadExportObservation> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .poll()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// Confirm a terminal snapshot with a same-session driver QUERY.
    /// Unlike normal polling, this reads the driver even for a retained Removed record.
    pub fn confirm_retired_export(
        &self,
        id: VirtualEndpointId,
        expected: [u64; 5],
    ) -> Result<super::EndpointSnapshot, BackendError> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .confirm_retired(id, expected)
    }

    /// Explicitly read Windows endpoint names on a control worker.
    ///
    /// This synchronous API has a separate cache from the lifecycle worker's
    /// background refresh. It can wait for Windows metadata.
    pub fn export_name_observations(
        &self,
        exports: &[VadEndpointNameTarget],
    ) -> Vec<VadEndpointNameObservation> {
        let mut observer = self
            .name_observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut reader = self.name_reader.clone();
        let mut clock = self.name_clock;
        observer.observe(exports, &mut reader, &mut clock)
    }

    /// Harvest detached Windows metadata before the normal driver poll. The
    /// prior snapshots select a refresh, and the new snapshots confirm which
    /// completed reads belong to the current PDO lifetimes.
    pub fn export_observations_with_names(
        &self,
    ) -> (Vec<VadExportObservation>, Vec<VadEndpointNameObservation>) {
        let targets = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .name_targets();
        poll_after_name_read(
            || {
                self.name_refresh
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .poll(
                        &targets,
                        self.name_clock.now(),
                        &NAME_READ_IN_FLIGHT,
                        || (self.name_reader.clone(), self.name_clock),
                    )
            },
            || self.export_observations(),
        )
    }

    pub fn set_export_gate(
        &self,
        id: VirtualEndpointId,
        expected: [u64; 5],
        open: bool,
        revision: u64,
        ticket: u64,
    ) -> Result<(), BackendError> {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).gate(
            id,
            expected,
            open,
            revision,
            ticket,
            &self.admission,
        )
    }

    pub fn retire_export(
        &self,
        id: VirtualEndpointId,
        expected: [u64; 5],
    ) -> Result<(), BackendError> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retire(id, expected)
    }

    /// Compatibility helper for explicit shutdown callers. Failed removals
    /// retain their identities; Stop must not call this method.
    pub fn retire_all(&self) -> Result<(), BackendError> {
        self.set_active_revision(None);
        let deadline = std::time::Instant::now() + REMOVE_TIMEOUT;
        loop {
            let views = self.export_observations();
            if views
                .iter()
                .all(|v| v.snapshot.is_some_and(|s| s.state() == PdoState::Removed))
            {
                return Ok(());
            }
            for view in views {
                let snapshot = view.snapshot.ok_or_else(|| {
                    BackendError::ResourceUnavailable(
                        "uncertain CREATE still belongs to the control session".into(),
                    )
                })?;
                if snapshot.state() == PdoState::Removed {
                    continue;
                }
                if snapshot.gate_open() {
                    self.set_export_gate(
                        view.endpoint_id,
                        lifecycle::stamp(snapshot),
                        false,
                        0,
                        0,
                    )?;
                } else if snapshot.state() != PdoState::Removing {
                    self.retire_export(view.endpoint_id, lifecycle::stamp(snapshot))?;
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(BackendError::ResourceUnavailable(
                    "VAD retirement is still pending".into(),
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn endpoint(
        &self,
        request: VirtualBoundaryRequest,
        intent: Intent,
        cancel: &CancellationToken,
    ) -> Result<(ControlClient, TransportEndpoint, Arc<SessionState>), BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let control = state.control.duplicate();
        let record = state
            .endpoints
            .get_mut(&request.endpoint_id)
            .ok_or_else(|| {
                BackendError::ResourceUnavailable(
                    "export has not been created by the lifecycle adapter".into(),
                )
            })?;
        record.reap_sessions();
        let snapshot = record
            .snapshot
            .filter(|s| s.state() == PdoState::Present)
            .ok_or_else(|| BackendError::ResourceUnavailable("export is not Present".into()))?;
        if record.removing
            || record.error.is_some()
            || record.spec.intent != intent
            || record.spec.channels as usize != request.channels
            || !record.sessions.is_empty()
        {
            return Err(BackendError::ResourceUnavailable(
                "export transport is retiring, occupied or incompatible".into(),
            ));
        }
        let session = Arc::new(SessionState::new(self.admission.clone()));
        record.sessions.push(session.clone());
        Ok((control, TransportEndpoint { snapshot }, session))
    }
}

fn client_error(error: ClientError) -> BackendError {
    match error {
        ClientError::DeadlineExceeded => {
            BackendError::ResourceUnavailable("VAD control operation timed out".into())
        }
        ClientError::PreparationFailed { .. } => {
            BackendError::ResourceUnavailable(error.to_string())
        }
        ClientError::Windows { .. } | ClientError::Io { .. } => {
            BackendError::ResourceUnavailable(error.to_string())
        }
        ClientError::SessionUncertain => BackendError::Failed(error.to_string()),
        // The pump loops consume quota rejections in-pass; one reaching here
        // means a deferral site was missed, which is a fault, not load.
        ClientError::KernelPcmQuotaFull => BackendError::Failed(error.to_string()),
        _ => BackendError::Unsupported(error.to_string()),
    }
}

impl VirtualBoundaryProvider for WindowsVadProvider {
    fn prepare_playback(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualPlayback, BackendError> {
        let capacity = carrier_capacity(request)?;
        let channels = Channels::try_from(request.channels as u32)
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;

        let (writer, reader) = audio_bridge(2, capacity, request.audio_byte_budget)
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
        let (control, endpoint, state) = self.endpoint(request, Intent::Playback, cancel)?;
        let capture = match self
            .input_capture
            .as_ref()
            .map(|capture| capture.reserve(request.endpoint_id))
            .transpose()
        {
            Ok(capture) => capture.flatten(),
            Err(error) => {
                state.drained.store(true, Ordering::Release);
                return Err(error);
            }
        };
        let session = VadSession::spawn_captured(
            WorkerConfig::Playback {
                control,
                endpoint,
                channels,
                writer,
                byte_budget: request.audio_byte_budget,
                buffer: request.buffer,
            },
            state,
            capture,
        )?;
        Ok(PreparedVirtualPlayback {
            carrier: reader,
            reset_epoch: session.reset_epoch(),
            producer_quiesced_epoch: session.state.producer_quiesced_epoch.clone(),
            consumer_quiesced_epoch: session.state.consumer_quiesced_epoch.clone(),
            probe: Arc::new(BoundaryProbe::default()),
            session: Box::new(session),
        })
    }

    fn prepare_microphone(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualMicrophone, BackendError> {
        let budget = request.prepared_budget()?;
        let capacity = carrier_capacity(request)?;
        let channels = Channels::try_from(request.channels as u32)
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;

        let (writer, reader) = audio_bridge(2, capacity, request.audio_byte_budget)
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
        let (control, endpoint, state) = self.endpoint(request, Intent::Microphone, cancel)?;
        let capture = match self
            .output_capture
            .as_ref()
            .map(|capture| capture.reserve(request.endpoint_id))
            .transpose()
        {
            Ok(capture) => capture.flatten(),
            Err(error) => {
                state.drained.store(true, Ordering::Release);
                return Err(error);
            }
        };
        let session = VadSession::spawn_captures(
            WorkerConfig::Microphone {
                control,
                endpoint,
                channels,
                reader,
                byte_budget: request.audio_byte_budget,
                budget,
            },
            state,
            None,
            capture,
        )?;
        Ok(PreparedVirtualMicrophone {
            carrier: writer,
            reset_epoch: session.reset_epoch(),
            producer_quiesced_epoch: session.state.producer_quiesced_epoch.clone(),
            consumer_quiesced_epoch: session.state.consumer_quiesced_epoch.clone(),
            probe: Arc::new(BoundaryProbe::default()),
            session: Box::new(session),
        })
    }
}

fn carrier_capacity(request: VirtualBoundaryRequest) -> Result<usize, BackendError> {
    if !(1..=2).contains(&request.channels)
        || !(44_100..=96_000).contains(&request.engine_sample_rate)
        || !(1..=4096).contains(&request.max_block_frames)
        || request.audio_byte_budget == 0
    {
        return Err(BackendError::Unsupported(
            "invalid VAD transport preparation shape".into(),
        ));
    }
    let native_frames = (request.max_block_frames as u64 * 48_000)
        .div_ceil(u64::from(request.engine_sample_rate)) as usize;
    if let Some(queue) = request
        .buffer
        .prepare(request.engine_sample_rate, request.max_demand_frames)
        .map_err(|error| BackendError::Unsupported(error.to_string()))?
    {
        return Ok(queue.capacity_frames as usize);
    }
    Ok((native_frames + 32).max(super::MAX_PACKET_FRAMES as usize))
}

enum WorkerConfig {
    Playback {
        control: ControlClient,
        endpoint: TransportEndpoint,
        channels: Channels,
        writer: AudioWriter<f32>,
        byte_budget: usize,
        buffer: crate::virtual_owner::VirtualBufferOptions,
    },
    Microphone {
        control: ControlClient,
        endpoint: TransportEndpoint,
        channels: Channels,
        reader: AudioReader<f32>,
        byte_budget: usize,
        budget: crate::virtual_owner::PreparedVirtualBudget,
    },
}

struct SessionState {
    active: std::sync::atomic::AtomicBool,
    status: std::sync::atomic::AtomicU8,
    cancel: std::sync::atomic::AtomicBool,
    failure: Mutex<Option<BackendError>>,
    reset_epoch: Arc<AtomicU64>,
    producer_quiesced_epoch: Arc<AtomicU64>,
    consumer_quiesced_epoch: Arc<AtomicU64>,
    drained: std::sync::atomic::AtomicBool,
    admitted_ticket: AtomicU64,
    admitted_revision: AtomicU64,
    stream_revoke_pending: std::sync::atomic::AtomicBool,
    admission: Arc<Admission>,
    telemetry: Arc<PcmTelemetry>,
}

#[cfg(test)]
thread_local! {
    static AFTER_TELEMETRY_SNAPSHOT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

impl SessionState {
    fn new(admission: Arc<Admission>) -> Self {
        Self {
            active: std::sync::atomic::AtomicBool::new(false),
            status: std::sync::atomic::AtomicU8::new(0),
            cancel: std::sync::atomic::AtomicBool::new(false),
            failure: Mutex::new(None),
            reset_epoch: Arc::new(AtomicU64::new(0)),
            producer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            consumer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            drained: std::sync::atomic::AtomicBool::new(false),
            admitted_ticket: AtomicU64::new(0),
            admitted_revision: AtomicU64::new(0),
            stream_revoke_pending: std::sync::atomic::AtomicBool::new(false),
            admission,
            telemetry: Arc::new(PcmTelemetry::default()),
        }
    }
    fn prepared(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && !self.cancel.load(Ordering::Acquire)
            && !self.drained.load(Ordering::Acquire)
    }
    fn admitted(&self) -> bool {
        self.prepared()
            && self.admission.matches(
                self.admitted_ticket.load(Ordering::Acquire),
                self.admitted_revision.load(Ordering::Acquire),
            )
    }
    fn revoke(&self) {
        self.admitted_revision.store(0, Ordering::Release);
    }

    fn telemetry_snapshot(&self) -> VadPcmTelemetrySnapshot {
        let snapshot = self.telemetry.snapshot();
        #[cfg(test)]
        AFTER_TELEMETRY_SNAPSHOT.with(|hook| {
            let pending = hook.borrow_mut().take();
            if let Some(pending) = pending {
                pending();
            }
        });
        snapshot
    }
}

struct VadSession {
    state: Arc<SessionState>,
    worker: Option<JoinHandle<()>>,
    capture: Option<Arc<input_capture::CaptureShared>>,
    output_capture: Option<Arc<output_capture::CaptureShared>>,
}

impl VadSession {
    fn spawn_captured(
        config: WorkerConfig,
        state: Arc<SessionState>,
        capture: Option<input_capture::CaptureWorker>,
    ) -> Result<Self, BackendError> {
        Self::spawn_captures(config, state, capture, None)
    }

    fn spawn_captures(
        config: WorkerConfig,
        state: Arc<SessionState>,
        capture: Option<input_capture::CaptureWorker>,
        output_capture: Option<output_capture::CaptureWorker>,
    ) -> Result<Self, BackendError> {
        let capture_shared = capture.as_ref().map(|capture| capture.shared());
        let output_shared = output_capture.as_ref().map(|capture| capture.shared());
        let worker_state = state.clone();
        let thread_guard = moiren_engine::threads::register_thread(
            "moiren-vad-pcm",
            moiren_engine::threads::ThreadClass::Rt,
        );
        let worker = thread::Builder::new()
            .name("moiren-vad-pcm".into())
            .spawn(move || {
                thread_guard.enter();
                run_worker(config, worker_state, capture, output_capture)
            })
            .map_err(|error| {
                state.drained.store(true, Ordering::Release);
                if let Some(capture) = &capture_shared {
                    capture.spawn_failed();
                }
                if let Some(capture) = &output_shared {
                    capture.spawn_failed();
                }
                BackendError::Failed(format!("start VAD worker: {error}"))
            })?;
        Ok(Self {
            state,
            worker: Some(worker),
            capture: capture_shared,
            output_capture: output_shared,
        })
    }

    fn reset_epoch(&self) -> Arc<AtomicU64> {
        self.state.reset_epoch.clone()
    }
}

impl VirtualResourceSession for VadSession {
    fn activate(&self) -> Result<(), BackendError> {
        if self.state.status.load(std::sync::atomic::Ordering::Acquire) == 2 {
            return Err(self
                .state
                .failure
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
                .unwrap_or_else(|| BackendError::ResourceUnavailable("VAD worker failed".into())));
        }
        self.state
            .active
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn cancel(&self) {
        self.state.revoke();
        self.state
            .cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn status(&self) -> OwnerStatus {
        match self.state.status.load(std::sync::atomic::Ordering::Acquire) {
            0 => OwnerStatus::Starting,
            1 => OwnerStatus::Running,
            2 => OwnerStatus::Failed(
                self.state
                    .failure
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone()
                    .unwrap_or_else(|| {
                        BackendError::ResourceUnavailable("VAD worker failed".into())
                    }),
            ),
            _ => OwnerStatus::Starting,
        }
    }

    fn stop_and_join(mut self: Box<Self>) -> Result<(), BackendError> {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let result = worker.join();
            if let Some(capture) = &self.capture {
                capture.joined(result.is_err());
            }
            if let Some(capture) = &self.output_capture {
                capture.joined(result.is_err());
            }
            result.map_err(|_| BackendError::WorkerPanicked)?;
        }
        match self.status() {
            OwnerStatus::Failed(error) => Err(error),
            _ => Ok(()),
        }
    }
}

impl Drop for VadSession {
    fn drop(&mut self) {
        // Preparation can fail before the session enters VirtualSessions.
        // Its control-side owner must still cancel and drain this worker.
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let result = worker.join();
            if let Some(capture) = &self.capture {
                capture.joined(result.is_err());
            }
            if let Some(capture) = &self.output_capture {
                capture.joined(result.is_err());
            }
        }
    }
}

fn run_worker(
    config: WorkerConfig,
    state: Arc<SessionState>,
    mut capture: Option<input_capture::CaptureWorker>,
    mut output_capture: Option<output_capture::CaptureWorker>,
) {
    // Match the physical paths' scheduling class: this thread paces bounded
    // PCM IO against native deadlines. Registration failure is non-fatal.
    let _mmcss = crate::win32_raii::Mmcss::audio();
    let playback = matches!(&config, WorkerConfig::Playback { .. });
    let result = catch_worker_result(&state, playback, || match config {
        WorkerConfig::Playback {
            control,
            endpoint,
            channels,
            writer,
            byte_budget,
            buffer,
        } => run_playback(
            control,
            endpoint,
            channels,
            Some(writer),
            (byte_budget, buffer),
            &state,
            capture.as_mut(),
        ),
        WorkerConfig::Microphone {
            control,
            endpoint,
            channels,
            reader,
            byte_budget,
            budget,
        } => run_microphone(
            control,
            endpoint,
            channels,
            Some(reader),
            (byte_budget, budget),
            &state,
            output_capture.as_mut(),
        ),
    });
    state.revoke();
    if let Some(capture) = capture.as_mut() {
        capture.finished(&result);
    }
    if let Some(capture) = output_capture.as_mut() {
        capture.finished(&result);
    }
    if let Err(error) = result {
        *state
            .failure
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(error);
        state.status.store(2, std::sync::atomic::Ordering::Release);
    }
    // run_* (or unwinding) has dropped/drained every overlapped PCM slot.
    state.drained.store(true, Ordering::Release);
}

fn catch_worker_result(
    state: &SessionState,
    playback: bool,
    run: impl FnOnce() -> Result<(), BackendError>,
) -> Result<(), BackendError> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or(Err(BackendError::WorkerPanicked));
    // The outer boundary also covers unwinding past run_playback's cleanup.
    // Drained below is still not a control-side worker-join witness.
    if playback {
        state.telemetry.publication.invalidate();
    }
    result
}

fn run_playback(
    mut control: ControlClient,
    endpoint: TransportEndpoint,
    channels: Channels,
    mut writer: Option<AudioWriter<f32>>,
    (byte_budget, buffer): (usize, crate::virtual_owner::VirtualBufferOptions),
    state: &SessionState,
    mut capture: Option<&mut input_capture::CaptureWorker>,
) -> Result<(), BackendError> {
    let mut current = endpoint.snapshot;
    let mut owner: Option<PcmOwner> = None;
    let mut bridge = None;
    let mut tickets = Vec::with_capacity(super::REQUEST_SLOTS);
    let mut order = pcm_worker::PacketOrder::default();
    let mut retired = RetiredPcm::new();
    // A newly prepared carrier belongs to epoch zero, even when a reset was
    // requested before this worker started. Never skip that first handshake.
    let mut observed_reset = 0;
    let mut transport_started = false;
    let result = (|| {
        while !state.cancel.load(std::sync::atomic::Ordering::Acquire) {
            if state.active.load(std::sync::atomic::Ordering::Acquire) {
                state.status.store(1, std::sync::atomic::Ordering::Release);
                let (queried, _) = transport::poll_with_started_transport(
                    &mut control,
                    current,
                    state,
                    transport_started,
                )?;
                current = queried;
                if let Some(capture) = capture.as_mut() {
                    capture.observe(current, state);
                }
                if !pcm_worker::quiesce_playback(state, &mut observed_reset, || {
                    teardown_playback(
                        &mut retired,
                        &mut owner,
                        &mut bridge,
                        &mut writer,
                        &mut tickets,
                    )
                }) {
                    thread::sleep(POLL_INTERVAL);
                    continue;
                }
                if transport::playback_ready(current, state, transport_started) {
                    if owner.is_none() {
                        // Latch admission before creating the owner. Later atomic
                        // revisions must never relabel this owner's borrowed PCM.
                        let admission_ticket = state.admitted_ticket.load(Ordering::Acquire);
                        let active_revision = state.admitted_revision.load(Ordering::Acquire);
                        let shape = current
                            .pcm_shape(control.capabilities())
                            .map_err(|e| client_error(e.into()))?;
                        buffer
                            .admit_native_packet(shape.frames())
                            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
                        bridge = Some(PcmPlaybackBridge::new(
                            channels,
                            shape.format(),
                            shape.frames() as usize,
                            byte_budget,
                            writer.take().expect("playback carrier is free"),
                        )?);
                        owner = Some(control.pcm_owner(current).map_err(client_error)?);
                        // Latch the actual owner and its original admission.
                        // Reopening even an identical native stamp breaks the
                        // diagnostic segment; never relabel borrowed old PCM.
                        state
                            .telemetry
                            .publication
                            .bind(telemetry::PublicationIdentity {
                                native_stamp: lifecycle::stamp(current),
                                reset_epoch: observed_reset,
                                admission_ticket,
                                active_revision,
                                format: shape.format() as u32,
                                channels: shape.channels() as u32,
                                packet_frames: shape.frames(),
                            });
                        if let Some(capture) = capture.as_mut() {
                            capture.bind(input_capture::VadInputCaptureIdentity {
                                stable_id: current.stable_id().to_le_bytes(),
                                native_stamp: lifecycle::stamp(current),
                                reset_epoch: observed_reset,
                                admission_ticket,
                                active_revision,
                                format: shape.format() as u32,
                                channels: shape.channels() as u32,
                                packet_frames: shape.frames(),
                            });
                        }
                        transport_started = true;
                        tickets.clear();
                        order = pcm_worker::PacketOrder::default();
                    }
                    match pcm_worker::playback_recorded(
                        owner.as_mut().expect("playback owner"),
                        bridge.as_mut().expect("playback bridge"),
                        &mut tickets,
                        &mut order,
                        state,
                        observed_reset,
                        capture.as_deref_mut(),
                    ) {
                        Ok(pcm_worker::PumpState::Current) => {
                            if let Err(error) = pcm_worker::wait_for_activity(
                                owner.as_mut().expect("playback owner"),
                                &tickets,
                                state,
                                observed_reset,
                            ) {
                                current =
                                    transport::after_io_error(&mut control, current, state, error)?;
                                teardown_playback(
                                    &mut retired,
                                    &mut owner,
                                    &mut bridge,
                                    &mut writer,
                                    &mut tickets,
                                );
                            }
                            continue;
                        }
                        result => {
                            if let Err(error) = result {
                                current =
                                    transport::after_io_error(&mut control, current, state, error)?;
                            }
                            teardown_playback(
                                &mut retired,
                                &mut owner,
                                &mut bridge,
                                &mut writer,
                                &mut tickets,
                            );
                        }
                    }
                } else {
                    teardown_playback(
                        &mut retired,
                        &mut owner,
                        &mut bridge,
                        &mut writer,
                        &mut tickets,
                    );
                }
            } else {
                teardown_playback(
                    &mut retired,
                    &mut owner,
                    &mut bridge,
                    &mut writer,
                    &mut tickets,
                );
            }
            retired.poll();
            thread::sleep(POLL_INTERVAL);
        }
        Ok(())
    })();
    state.revoke();
    let close_result = close_worker_gate(&mut control, &mut current, Intent::Playback);
    teardown_playback(
        &mut retired,
        &mut owner,
        &mut bridge,
        &mut writer,
        &mut tickets,
    );
    let drain_result = retired.finish();
    combine_worker_results(combine_worker_results(result, close_result), drain_result)
}

/// Parked retired PCM owners whose cancelled requests the driver has not yet
/// completed. Stack-allocated inside each transport worker; `poll` runs once
/// per pump iteration and is a no-op when empty. Parking adds no thread or
/// allocation; terminal fault formatting may allocate on this non-RT worker.
///
/// Capacity two bounds the pathological case: a fresh retire while two
/// generations of requests are still stuck falls back to the bounded blocking
/// drain for the oldest (the pre-fix behavior), keeping the park finite.
/// Each entry carries the retire age so eviction always selects the true
/// oldest generation once `poll` starts recycling slots.
struct RetiredPcm {
    parked: [(Option<ResidualPcm>, u64); RETIRE_PARK_SLOTS],
    next_age: u64,
    failure: Option<BackendError>,
}

const RETIRE_PARK_SLOTS: usize = 2;

impl RetiredPcm {
    fn new() -> Self {
        Self {
            parked: std::array::from_fn(|_| (None, 0)),
            next_age: 0,
            failure: None,
        }
    }

    /// Index of the oldest parked generation. Ages persist across `poll`
    /// recycling, so a freed-then-refilled slot never masquerades as oldest.
    fn oldest(&self) -> usize {
        if self.parked[0].1 <= self.parked[1].1 {
            0
        } else {
            1
        }
    }

    /// Retire `owner`, parking any residual. The only slow path is a full
    /// park: the oldest residual then gets the full bounded budget and its
    /// Drop's final safety drain, and the new residual takes its slot.
    fn retire(&mut self, owner: PcmOwner, endpoint: &'static str) {
        let age = self.next_age;
        self.next_age = self.next_age.wrapping_add(1);
        let mut residual = None;
        if owner.retire(PCM_RETIRE_QUICK_DRAIN, &mut residual) {
            return;
        }
        let Some(mut residual) = residual else {
            return;
        };
        if let Some(error) = residual.take_shutdown_failure() {
            self.retain_failure(error);
        }
        if residual.pending() == 0 {
            // A terminal fault is still a cleanup failure, but has already
            // relinquished every request. Do not park a fully drained owner.
            return;
        }
        if let Some(index) = self.parked.iter().position(|(slot, _)| slot.is_none()) {
            self.parked[index] = (Some(residual), age);
        } else {
            // Two residual generations already outstanding: the driver has
            // stalled every recovery for the quick bound twice over. Fall
            // back to the pre-fix bounded blocking drain for the oldest.
            let victim = self.oldest();
            let (mut oldest, _) = std::mem::take(&mut self.parked[victim]);
            if let Some(oldest) = oldest.as_mut() {
                log::warn!(
                    target: "moiren::audio::vad",
                    "event=pcm_retire_park_full endpoint={endpoint} oldest_pending={}",
                    oldest.pending()
                );
                oldest.drain(PCM_SHUTDOWN_TIMEOUT);
                if let Some(error) = oldest.take_shutdown_failure() {
                    self.retain_failure(error);
                }
                if oldest.pending() != 0 {
                    self.retain_failure(ClientError::DeadlineExceeded);
                    log::warn!(
                        target: "moiren::audio::vad",
                        "event=pcm_retire_park_full_timeout endpoint={endpoint}"
                    );
                }
            }
            self.parked[victim] = (Some(residual), age);
            return;
        }
        log::debug!(
            target: "moiren::audio::vad",
            "event=pcm_retire_parked endpoint={endpoint} pending={}",
            self.parked
                .iter()
                .filter_map(|(residual, _)| residual.as_ref())
                .map(|residual| residual.pending())
                .sum::<usize>()
        );
    }

    /// Non-blocking collect pass over every parked residual.
    fn poll(&mut self) {
        for (slot, _) in &mut self.parked {
            if let Some(residual) = slot {
                residual.drain(Duration::ZERO);
                if let Some(error) = residual.take_shutdown_failure() {
                    self.failure.get_or_insert_with(|| client_error(error));
                }
                if residual.pending() == 0 {
                    *slot = None;
                }
            }
        }
    }

    /// Worker-exit drain: bounded collect, then Drop's final safety drain.
    fn finish(&mut self) -> Result<(), BackendError> {
        for (slot, _) in &mut self.parked {
            if let Some(mut residual) = slot.take() {
                residual.drain(PCM_SHUTDOWN_TIMEOUT);
                if let Some(error) = residual.take_shutdown_failure() {
                    self.failure.get_or_insert_with(|| client_error(error));
                }
                if residual.pending() != 0 {
                    self.failure
                        .get_or_insert_with(|| client_error(ClientError::DeadlineExceeded));
                    log::warn!(
                        target: "moiren::audio::vad",
                        "event=pcm_retire_exit_timeout pending={}",
                        residual.pending()
                    );
                }
                let _ = residual;
            }
        }
        self.failure.take().map_or(Ok(()), Err)
    }

    fn retain_failure(&mut self, error: ClientError) {
        // Bound retained worker evidence to the first cleanup failure. Each
        // owner already retains all four distinct terminal slot outcomes.
        self.failure.get_or_insert_with(|| client_error(error));
    }
}

fn teardown_playback(
    retired: &mut RetiredPcm,
    owner: &mut Option<PcmOwner>,
    bridge: &mut Option<PcmPlaybackBridge>,
    writer: &mut Option<AudioWriter<f32>>,
    tickets: &mut Vec<PcmTicket>,
) {
    if let Some(pcm) = owner.take() {
        retired.retire(pcm, "playback");
    }
    tickets.clear();
    if let Some(bridge) = bridge.take() {
        *writer = Some(bridge.into_carrier());
    }
}

fn run_microphone(
    mut control: ControlClient,
    endpoint: TransportEndpoint,
    channels: Channels,
    mut reader: Option<AudioReader<f32>>,
    (byte_budget, budget): (usize, crate::virtual_owner::PreparedVirtualBudget),
    state: &SessionState,
    mut capture: Option<&mut output_capture::CaptureWorker>,
) -> Result<(), BackendError> {
    let mut current = endpoint.snapshot;
    let mut owner: Option<PcmOwner> = None;
    let mut bridge = None;
    let mut tickets = Vec::with_capacity(super::REQUEST_SLOTS);
    let mut pump = None;
    let mut observed_reset = 0;
    let mut transport_started = false;
    let mut reprime_after_reset = false;
    let mut retired = RetiredPcm::new();
    let result = (|| {
        while !state.cancel.load(std::sync::atomic::Ordering::Acquire) {
            if state.active.load(std::sync::atomic::Ordering::Acquire) {
                state.status.store(1, std::sync::atomic::Ordering::Release);
                let (queried, _) = transport::poll_with_started_transport(
                    &mut control,
                    current,
                    state,
                    transport_started,
                )?;
                current = queried;
                if let Some(capture) = capture.as_mut() {
                    capture.observe(current, state);
                }
                if state.reset_epoch.load(Ordering::Acquire) != observed_reset {
                    teardown_microphone(
                        &mut retired,
                        &mut owner,
                        &mut bridge,
                        &mut reader,
                        &mut tickets,
                        capture.as_deref_mut(),
                    );
                    if !pcm_worker::quiesce_microphone(
                        state,
                        &mut observed_reset,
                        reader.as_mut().expect("microphone carrier is free"),
                    ) {
                        thread::sleep(POLL_INTERVAL);
                        continue;
                    }
                    // A completed fence re-primes the microphone carrier
                    // before the first fresh submission: a bounded native-
                    // side wait instead of ~20 s of partial silence (see
                    // MicrophonePump::arm_reprime).
                    reprime_after_reset = true;
                }
                if transport::microphone_running(current, state) {
                    if owner.is_none() {
                        let admission_ticket = state.admitted_ticket.load(Ordering::Acquire);
                        let active_revision = state.admitted_revision.load(Ordering::Acquire);
                        let shape = current
                            .pcm_shape(control.capabilities())
                            .map_err(|e| client_error(e.into()))?;
                        let capacity = u32::try_from(
                            reader
                                .as_ref()
                                .expect("microphone carrier is free")
                                .capacity_frames(),
                        )
                        .map_err(|_| {
                            BackendError::Unsupported("microphone carrier capacity overflow".into())
                        })?;
                        let reprime = budget
                            .microphone_reprime(shape.frames(), capacity)
                            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
                        log::debug!(target: "moiren::audio::vad", "event=microphone_reprime_budget admitted={reprime:?}");
                        bridge = Some(PcmMicrophoneBridge::new(
                            channels,
                            shape.format(),
                            shape.frames() as usize,
                            byte_budget,
                            reader.take().expect("microphone carrier is free"),
                        )?);
                        owner = Some(control.pcm_owner(current).map_err(client_error)?);
                        if let Some(capture) = capture.as_mut() {
                            capture.bind(output_capture::VadOutputCaptureIdentity {
                                stable_id: current.stable_id().to_le_bytes(),
                                native_stamp: lifecycle::stamp(current),
                                reset_epoch: observed_reset,
                                admission_ticket,
                                active_revision,
                                format: shape.format() as u32,
                                channels: shape.channels() as u32,
                                packet_frames: shape.frames(),
                            });
                        }
                        transport_started = true;
                        tickets.clear();
                        let mut fresh = pcm_worker::MicrophonePump::prepared(reprime);
                        if reprime_after_reset {
                            fresh.arm_reprime(Instant::now())?;
                            reprime_after_reset = false;
                        }
                        pump = Some(fresh);
                    }
                    match pcm_worker::microphone_recorded(
                        owner.as_mut().expect("microphone owner"),
                        bridge.as_mut().expect("microphone bridge"),
                        &mut tickets,
                        pump.as_mut().expect("microphone pump"),
                        (state, observed_reset),
                        Instant::now,
                        capture.as_deref_mut(),
                    ) {
                        Ok(pcm_worker::PumpState::Current) => {
                            if let Err(error) = pcm_worker::wait_for_microphone(
                                owner.as_mut().expect("microphone owner"),
                                &tickets,
                                pump.as_mut().expect("microphone pump"),
                                state,
                                observed_reset,
                                Instant::now(),
                                thread::sleep,
                            ) {
                                current =
                                    transport::after_io_error(&mut control, current, state, error)?;
                                teardown_microphone(
                                    &mut retired,
                                    &mut owner,
                                    &mut bridge,
                                    &mut reader,
                                    &mut tickets,
                                    capture.as_deref_mut(),
                                );
                            }
                            continue;
                        }
                        result => {
                            if let Err(error) = result {
                                current =
                                    transport::after_io_error(&mut control, current, state, error)?;
                            }
                            teardown_microphone(
                                &mut retired,
                                &mut owner,
                                &mut bridge,
                                &mut reader,
                                &mut tickets,
                                capture.as_deref_mut(),
                            );
                        }
                    }
                } else {
                    teardown_microphone(
                        &mut retired,
                        &mut owner,
                        &mut bridge,
                        &mut reader,
                        &mut tickets,
                        capture.as_deref_mut(),
                    );
                }
            } else {
                teardown_microphone(
                    &mut retired,
                    &mut owner,
                    &mut bridge,
                    &mut reader,
                    &mut tickets,
                    capture.as_deref_mut(),
                );
            }
            retired.poll();
            transport::wait_for_microphone_poll(
                current,
                control.capabilities(),
                state,
                transport_started,
                observed_reset,
                thread::sleep,
            );
        }
        Ok(())
    })();
    state.revoke();
    let close_result = close_worker_gate(&mut control, &mut current, Intent::Microphone);
    teardown_microphone(
        &mut retired,
        &mut owner,
        &mut bridge,
        &mut reader,
        &mut tickets,
        capture,
    );
    let drain_result = retired.finish();
    combine_worker_results(combine_worker_results(result, close_result), drain_result)
}

fn combine_worker_results(
    result: Result<(), BackendError>,
    cleanup: Result<(), BackendError>,
) -> Result<(), BackendError> {
    match (result, cleanup) {
        (Err(work), Err(cleanup)) => Err(BackendError::Failed(format!(
            "VAD worker: {work}; VAD cleanup: {cleanup}"
        ))),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn teardown_microphone(
    retired: &mut RetiredPcm,
    owner: &mut Option<PcmOwner>,
    bridge: &mut Option<PcmMicrophoneBridge>,
    reader: &mut Option<AudioReader<f32>>,
    tickets: &mut Vec<PcmTicket>,
    capture: Option<&mut output_capture::CaptureWorker>,
) {
    if let Some(pcm) = owner.take() {
        if let Some(capture) = capture {
            capture.retired();
        }
        retired.retire(pcm, "microphone");
    }
    tickets.clear();
    if let Some(bridge) = bridge.take() {
        *reader = Some(bridge.into_carrier());
    }
    // A concurrent graph write may still publish old PCM after this teardown.
    // Only quiesce_microphone may discard, after acquiring the producer fence.
}

fn close_worker_gate(
    control: &mut ControlClient,
    current: &mut super::EndpointSnapshot,
    caller_intent: Intent,
) -> Result<(), BackendError> {
    // Closing during shutdown is safe for the latest native stream, but opening
    // is never allowed to refresh its expected snapshot this way.
    let queried = control.query(current.key());
    log::debug!(
        target: "moiren::audio::vad",
        "event=worker_gate_close_query caller_intent={caller_intent:?} previous={current:?} result={queried:?}"
    );
    *current = queried.map_err(client_error)?;
    if current.gate_open() {
        let closed = control.close_gate(*current);
        log::debug!(
            target: "moiren::audio::vad",
            "event=worker_gate_close_result caller_intent={caller_intent:?} previous={current:?} result={closed:?}"
        );
        *current = closed.map_err(client_error)?;
    } else {
        log::debug!(
            target: "moiren::audio::vad",
            "event=worker_gate_close_result caller_intent={caller_intent:?} decision=already_closed snapshot={current:?}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_interface_dual_capture_rejects_either_budget_before_connect() {
        let id = VirtualEndpointId::from_bytes([0x51; 16]);
        for (input, output) in [
            (None, Some((id, 0))),
            (None, Some((id, 480_001))),
            (Some((id, 480)), Some((id, u32::MAX))),
            (Some((id, 0)), Some((id, 480))),
        ] {
            let connected = std::cell::Cell::new(false);
            let result = WindowsVadProvider::with_captures(input, output, |_, _| {
                connected.set(true);
                Err(BackendError::ResourceUnavailable("connect sentinel".into()))
            });
            assert!(!connected.get());
            assert!(matches!(result, Err(BackendError::Unsupported(_))));
        }
    }

    #[test]
    fn selected_interface_dual_capture_reserves_independently_and_preserves_connect_error() {
        let input = VirtualEndpointId::from_bytes([0x51; 16]);
        let output = VirtualEndpointId::from_bytes([0x52; 16]);
        for (want_input, want_output) in
            [(true, false), (false, true), (true, true), (false, false)]
        {
            let connected = std::cell::Cell::new(false);
            let result = WindowsVadProvider::with_captures(
                want_input.then_some((input, 1)),
                want_output.then_some((output, 480_000)),
                |playback, microphone| {
                    connected.set(true);
                    assert_eq!(playback.is_some(), want_input);
                    assert_eq!(microphone.is_some(), want_output);
                    if let Some(capture) = playback {
                        assert!(capture.reserve(output)?.is_none());
                        assert!(capture.reserve(input)?.is_some());
                    }
                    if let Some(capture) = microphone {
                        assert!(capture.reserve(input)?.is_none());
                        assert!(capture.reserve(output)?.is_some());
                    }
                    Err(BackendError::ResourceUnavailable("connect sentinel".into()))
                },
            );
            assert!(connected.get());
            assert!(
                matches!(result, Err(BackendError::ResourceUnavailable(text)) if text == "connect sentinel")
            );
        }
    }

    #[test]
    fn selected_interface_input_capture_rejects_invalid_budget_before_connect() {
        for frames in [0, 480_001, u32::MAX] {
            let connected = std::cell::Cell::new(false);
            let result = WindowsVadProvider::with_input_capture(
                VirtualEndpointId::from_bytes([0x42; 16]),
                frames,
                |_| {
                    connected.set(true);
                    Err(BackendError::ResourceUnavailable("connect sentinel".into()))
                },
            );
            assert!(!connected.get(), "invalid budget {frames} reached connect");
            assert!(matches!(
                result,
                Err(BackendError::Unsupported(message))
                    if message == "input capture frames must be 1..=480000"
            ));
        }
    }

    #[test]
    fn selected_interface_input_capture_valid_bounds_preserve_connect_error() {
        let endpoint = VirtualEndpointId::from_bytes([0x42; 16]);
        for frames in [1, 480_000] {
            let connected = std::cell::Cell::new(false);
            let failure = BackendError::ResourceUnavailable("connect sentinel".into());
            let result = WindowsVadProvider::with_input_capture(endpoint, frames, |capture| {
                connected.set(true);
                assert!(
                    capture
                        .reserve(VirtualEndpointId::from_bytes([0x43; 16]))?
                        .is_none()
                );
                assert!(capture.reserve(endpoint)?.is_some());
                Err(failure.clone())
            });
            assert!(
                connected.get(),
                "valid budget {frames} never reached connect"
            );
            assert!(matches!(result, Err(error) if error == failure));
        }
    }

    #[test]
    fn publication_telemetry_worker_panic_retains_calls_and_invalidates_original_owner() {
        let state = SessionState::new(Arc::new(Admission::new()));
        state.telemetry.publication.bind(PublicationIdentity {
            native_stamp: [1, 2, 3, 4, 5],
            reset_epoch: 0,
            admission_ticket: 2,
            active_revision: 1,
            format: 1,
            channels: 2,
            packet_frames: 144,
        });
        let result = catch_worker_result(&state, true, || {
            state
                .telemetry
                .publication
                .record(Some(10), Some(11), Ok(true), 144, 1, true);
            panic!("publication worker regression");
        });
        assert_eq!(result, Err(BackendError::WorkerPanicked));
        let snapshot = state.telemetry.publication.snapshot().unwrap();
        assert_eq!(snapshot.successful_decode_calls, 1);
        assert_eq!(snapshot.decode_ok_frames, 144);
        assert!(snapshot.invalidated);
        assert_eq!(snapshot.carrier_publication_effect_known, None);
        assert_eq!(snapshot.complete_delivery_coverage, None);
    }

    #[test]
    fn pcm_cancel_worker_completion_retains_both_work_and_gate_cleanup_faults() {
        let work = BackendError::ResourceUnavailable("distinct PCM work failure".into());
        let close = BackendError::ResourceUnavailable("distinct close gate failure".into());
        let combined = combine_worker_results(Err(work.clone()), Err(close.clone())).unwrap_err();
        assert!(combined.to_string().contains("distinct PCM work failure"));
        assert!(combined.to_string().contains("distinct close gate failure"));
        assert_eq!(combine_worker_results(Err(work.clone()), Ok(())), Err(work));
        assert_eq!(
            combine_worker_results(Ok(()), Err(close.clone())),
            Err(close)
        );
        assert_eq!(combine_worker_results(Ok(()), Ok(())), Ok(()));
    }

    #[test]
    fn pcm_cancel_retired_owner_keeps_terminal_cleanup_fault_until_worker_finish() {
        let mut retired = RetiredPcm::new();
        retired.retain_failure(ClientError::Io {
            operation: "VAD PCM shutdown terminal failures",
            source: std::io::Error::other("slot=2 HRESULT=0x80070005"),
        });
        retired.poll();
        let error = retired
            .finish()
            .expect_err("drained storage must not erase cleanup failure");
        assert!(error.to_string().contains("slot=2 HRESULT=0x80070005"));
    }

    #[test]
    fn export_observation_is_a_detached_public_control_snapshot() {
        let endpoint_id = VirtualEndpointId::from_bytes([0x42; 16]);
        let observation = VadExportObservation::from(ExportView {
            spec: ExportSpec {
                id: endpoint_id,
                intent: Intent::Playback,
                channels: Channels::Stereo,
                name: "Probe playback".into(),
                allow_default: false,
            },
            snapshot: None,
            removed_via_query: false,
            removing: true,
            error: Some("CREATE timeout".into()),
            transport_prepared: false,
            telemetry: Some(VadPcmTelemetrySnapshot {
                schema_version: 2,
                submission_attempts: 3,
                ..VadPcmTelemetrySnapshot::default()
            }),
            diagnostic_provenance: VadExportDiagnosticProvenance::Fresh,
        });

        assert_eq!(observation.endpoint_id, endpoint_id);
        assert_eq!(observation.spec_name, "Probe playback");
        assert!(observation.snapshot.is_none());
        assert!(!observation.transport_prepared);
        assert_eq!(observation.telemetry.unwrap().submission_attempts, 3);
        assert_eq!(observation.error.as_deref(), Some("CREATE timeout"));
    }

    #[test]
    fn park_full_eviction_selects_the_oldest_generation_not_the_lowest_slot() {
        let mut retired = RetiredPcm::new();
        // Simulate retire order: slot 0 age 5, slot 1 age 3 — slot 1 parked
        // second but slot 0 is older only if ages say so. Pin the policy:
        // eviction picks the smallest age, and `poll` recycling a slot never
        // turns a younger generation into the victim by slot index alone.
        retired.parked[0].1 = 5;
        retired.parked[1].1 = 3;
        assert_eq!(retired.oldest(), 1);
        // A recycled slot keeps a stale age until refilled; the comparison
        // stays age-driven. Ages never compare equal in practice because
        // `next_age` is monotonic, but ties must resolve deterministically.
        retired.parked[1].1 = 5;
        assert_eq!(retired.oldest(), 0);
        retired.parked[0].1 = u64::MAX;
        retired.parked[1].1 = 0;
        assert_eq!(retired.oldest(), 1);
    }
}
