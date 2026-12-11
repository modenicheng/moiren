use std::{
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use moiren_core::{graph::NodeId, protocol::ProcessorId};
use thiserror::Error;

use super::{EngineProject, NodeConfig};
use crate::{
    compiler::{CompiledBindings, NodeBindings},
    node::DeviceOptions,
    runtime::Engine,
    sample::ProcessingSample,
};

type CancelHook = Box<dyn Fn() + Send + Sync>;

#[derive(Clone, Default)]
pub struct CancellationToken {
    inner: Arc<Cancellation>,
}
#[derive(Default)]
struct Cancellation {
    cancelled: AtomicBool,
    hooks: Mutex<Vec<CancelHook>>,
    wake: Condvar,
}

impl CancellationToken {
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }
    pub fn cancel(&self) {
        if !self.inner.cancelled.swap(true, Ordering::AcqRel) {
            let hooks = std::mem::take(
                &mut *self
                    .inner
                    .hooks
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()),
            );
            self.inner.wake.notify_all();
            for hook in hooks {
                let _ = catch_unwind(AssertUnwindSafe(hook));
            }
        }
    }
    /// Hooks run on a non-RT caller and must only wake native preparation/owners.
    pub fn on_cancel(&self, hook: impl Fn() + Send + Sync + 'static) -> Result<(), BackendError> {
        let mut hooks = self
            .inner
            .hooks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if self.is_cancelled() {
            drop(hooks);
            catch_unwind(AssertUnwindSafe(hook)).map_err(|_| BackendError::WorkerPanicked)?;
        } else if hooks.len() < 16 {
            hooks.push(Box::new(hook));
        } else {
            return Err(BackendError::Failed(
                "cancellation hook capacity exhausted".into(),
            ));
        }
        Ok(())
    }
    pub fn wait_cancelled(&self, timeout: Duration) -> bool {
        let hooks = self
            .inner
            .hooks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _guard = self
            .inner
            .wake
            .wait_timeout_while(hooks, timeout, |_| !self.is_cancelled())
            .unwrap_or_else(|poison| poison.into_inner());
        self.is_cancelled()
    }
}

/// The closed category set behind [`BackendError::ResourceUnavailable`] (audit
/// remediation): why a needed resource is not usable right now. Each category
/// names a cluster of production sites; the free-form `detail` string stays
/// log-only and never reaches a user-visible cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableKind {
    /// The device, endpoint or transport lease is held by another exclusive
    /// owner (WASAPI device-in-use, the ASIO callback lease, USB/IP or VAD
    /// session leases, an export transport still retiring or occupied).
    Busy,
    /// The ASIO driver is not registered, refused activation or
    /// initialization, or reports itself not present.
    DriverUnavailable,
    /// The ASIO driver reported a runtime condition that requires reopening
    /// the stream (rate change, clock loss, reset/resync or buffer-change
    /// request, invalid callback delivery).
    DriverStateChanged,
    /// The driver exposes no channels in the requested direction.
    DirectionMissing,
    /// The referenced device, control interface or export is not present
    /// (USB/IP device, VAD control interface, export snapshots).
    NotPresent,
    /// A lifecycle transition is still in flight or unconfirmed (pending
    /// retirement or destruction, an uncertain CREATE, recreation before a
    /// confirmed removal).
    Pending,
    /// A bounded wait expired (native open/teardown deadlines, a control
    /// deadline).
    Timeout,
    /// The owning worker (process capture, virtual realtime owner, VAD
    /// worker) stopped.
    OwnerStopped,
    /// A platform or control-plane call failed while managing the resource
    /// (clock timer or stop query, VAD discovery/control I/O, driver
    /// preparation reports).
    PlatformFailure,
    /// An internal tracking capacity was reached.
    Capacity,
    /// A lifecycle precondition was not met (for example the export gate is
    /// still open).
    InvalidSequence,
}

impl fmt::Display for UnavailableKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Busy => "busy",
            Self::DriverUnavailable => "driver unavailable",
            Self::DriverStateChanged => "driver state changed",
            Self::DirectionMissing => "direction missing",
            Self::NotPresent => "not present",
            Self::Pending => "pending",
            Self::Timeout => "timeout",
            Self::OwnerStopped => "owner stopped",
            Self::PlatformFailure => "platform failure",
            Self::Capacity => "capacity",
            Self::InvalidSequence => "invalid sequence",
        };
        f.write_str(text)
    }
}

/// The closed category set behind [`BackendError::ResourceAbsent`] (audit
/// remediation): how the endpoint's device was lost. The free-form `detail`
/// string stays log-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsentKind {
    /// The device was invalidated by the driver, or the audio service driving
    /// it stopped, or the endpoint no longer resolved (WASAPI
    /// DEVICE_INVALIDATED / SERVICE_NOT_RUNNING / not-found).
    DeviceInvalidated,
    /// The endpoint exists but its device state is not ACTIVE.
    EndpointInactive,
    /// A latched endpoint notification that no longer distinguishes device
    /// removal from a transition away from ACTIVE.
    RemovedOrInactive,
}

impl fmt::Display for AbsentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::DeviceInvalidated => "device invalidated",
            Self::EndpointInactive => "endpoint inactive",
            Self::RemovedOrInactive => "removed or inactive",
        };
        f.write_str(text)
    }
}

/// The closed category set behind [`BackendError::Unsupported`] (audit
/// remediation): which part of the requested configuration the backend cannot
/// honor. The free-form `detail` string stays log-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedKind {
    /// The sample encoding cannot be represented or decoded, or enabled
    /// channels carry mixed effective encodings.
    SampleFormat,
    /// The sample rate is outside the supported set, disagrees with the
    /// driver's current rate, or changed during a query.
    SampleRate,
    /// The buffer shape (frame count) is outside bounds, unsupported by the
    /// driver, or broke the prepared packet contract.
    BufferShape,
    /// The device or driver reported invalid, inconsistent or missing
    /// metadata (mix formats, periods, buffer ranges, null packets).
    DriverContract,
    /// The device selector string is malformed (not a CLSID/service identity).
    InvalidSelector,
    /// The request or prepared state violates the documented envelope
    /// (endpoint/rate/channel/budget shapes, binding drift, demo limits).
    InvalidRequest,
    /// The device or driver rejected the requested configuration through an
    /// error code or a negotiation mismatch.
    DeviceRejected,
    /// The platform or process architecture cannot host this backend path, or
    /// a platform primitive failed while preparing it.
    PlatformLimit,
    /// The virtual PCM bridge or boundary staging limits (mono/stereo,
    /// bounded carrier) are violated.
    BoundaryLayout,
    /// The device, mode or driver lacks a required capability (PCM transport,
    /// exact-period guarantee, f64 processing, mono/stereo capture).
    CapabilityMissing,
}

impl fmt::Display for UnsupportedKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::SampleFormat => "sample format",
            Self::SampleRate => "sample rate",
            Self::BufferShape => "buffer shape",
            Self::DriverContract => "driver contract",
            Self::InvalidSelector => "invalid selector",
            Self::InvalidRequest => "invalid request",
            Self::DeviceRejected => "device rejected",
            Self::PlatformLimit => "platform limit",
            Self::BoundaryLayout => "boundary layout",
            Self::CapabilityMissing => "capability missing",
        };
        f.write_str(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackendError {
    #[error("resource unavailable: {kind}: {detail}")]
    ResourceUnavailable {
        kind: UnavailableKind,
        detail: String,
    },
    /// The endpoint's device is gone: it was removed, disabled, or its audio
    /// infrastructure stopped while the owner was running. Absence-class
    /// (issue #105 runtime unplug): unlike [`BackendError::ResourceUnavailable`]
    /// this is not a blocked preparation — the owning backend re-prepares at
    /// once and degrades the missing endpoint to a null stream, and a
    /// prepare/open that fails this way still reports waiting-for-resources.
    #[error("resource absent: {kind}: {detail}")]
    ResourceAbsent { kind: AbsentKind, detail: String },
    #[error("unsupported backend configuration: {kind}: {detail}")]
    Unsupported {
        kind: UnsupportedKind,
        detail: String,
    },
    #[error("no supported exclusive sample format at {sample_rate} Hz")]
    ExclusiveFormatUnsupported { sample_rate: u32 },
    #[error(
        "exclusive buffer of {requested_frames} frames is below the device minimum of {minimum_frames} frames at {sample_rate} Hz (next preset: {next_preset:?})"
    )]
    ExclusiveBufferBelowMinimum {
        requested_frames: usize,
        minimum_frames: u32,
        sample_rate: u32,
        next_preset: Option<u32>,
    },
    #[error("backend failed: {0}")]
    Failed(String),
    #[error("preparation cancelled")]
    Cancelled,
    #[error("backend worker panicked")]
    WorkerPanicked,
}

/// The physical stream request that reached the backend, before negotiation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOpenFailure {
    pub node: NodeId,
    pub endpoint: String,
    pub input: bool,
    pub requested: DeviceOptions,
    pub reason: BackendError,
}

impl BackendError {
    pub(super) fn is_resource_wait(&self) -> bool {
        matches!(
            self,
            Self::ResourceUnavailable { .. } | Self::ResourceAbsent { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareMode {
    Initial,
    Update,
}

pub struct PrepareRequest<'a> {
    pub project: &'a EngineProject,
    pub mode: PrepareMode,
    pub reuse: &'a [(NodeId, ProcessorId)],
    pub graph_revision: u64,
    pub owner_generation: u64,
    pub resource_generation: u64,
    pub signal_host: &'a moiren_signal::HostControl,
}

/// The backend prepares IO/observers, never compiles the logical graph.
/// Update preparation leaves reused IO nodes unbound and returns no transport.
pub trait EngineBackend<S: ProcessingSample>: Send + Sync + 'static {
    fn prepare(
        &self,
        request: PrepareRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<PreparedBackend<S>, BackendError>;
    /// Nonblocking, one event per call, and probing must stay off the
    /// polling thread: implementations run device probes as bounded sweeps
    /// on their own short-lived threads (abandoned at a deadline, their
    /// outcome reported as unknown — never dressed up as present or
    /// absent) and return `None` while a sweep is in flight. There is no
    /// cancel token by design: the poll's side effect is a bounded,
    /// deadline-abandoned probe, not a blocking wait, and probing stops
    /// when the host stops calling.
    fn poll_resource(&self) -> Option<ResourceEvent> {
        None
    }
}

/// Lets type-erased backends flow into `EngineHost::open(impl EngineBackend)`
/// without each caller wrapping them in a forwarding newtype.
impl<S: ProcessingSample> EngineBackend<S> for Box<dyn EngineBackend<S>> {
    fn prepare(
        &self,
        request: PrepareRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<PreparedBackend<S>, BackendError> {
        (**self).prepare(request, cancel)
    }
    fn poll_resource(&self) -> Option<ResourceEvent> {
        (**self).poll_resource()
    }
}

pub struct PreparedBackend<S: ProcessingSample> {
    pub bindings: NodeBindings<S>,
    pub transport: Option<Box<dyn PreparedTransport<S>>>,
}

/// COM objects stay on their native threads; this is only a movable handoff.
pub trait PreparedTransport<S: ProcessingSample>: Send + 'static {
    fn attach(
        self: Box<Self>,
        engine: Engine<S>,
        bindings: &CompiledBindings,
        cancel: CancellationToken,
    ) -> Result<Box<dyn BackendOwner<S>>, Box<AttachFailure<S>>>;
}

pub struct AttachFailure<S: ProcessingSample> {
    pub engine: Engine<S>,
    pub error: BackendError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerStatus {
    Starting,
    Running,
    Failed(BackendError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerTimeline {
    pub epoch: u64,
    pub revision: u64,
    pub frame: u64,
}

/// Must preserve Engine ownership on every native error and caught RT panic.
/// stop_and_join is non-RT, must not panic, and returns only after native
/// teardown — or after its bounded teardown deadline, in which case a wedged
/// native owner may still hold the Engine and [`OwnerReturn::engine`] is
/// `None` (the runtime is dropped when the driver call finally returns).
pub trait BackendOwner<S: ProcessingSample>: Send + 'static {
    /// Opens the prepared owner's start gate. Attach must not start audio.
    /// Called once by the coordinator after current-basis/closing validation.
    fn activate(&self) -> Result<(), BackendError>;
    fn cancel(&self);
    fn status(&self) -> OwnerStatus;
    fn timeline(&self) -> Option<OwnerTimeline>;
    fn stop_and_join(self: Box<Self>) -> OwnerReturn<S>;
}

pub struct OwnerReturn<S: ProcessingSample> {
    /// `None` only under bounded-teardown abandonment (issue #105): the
    /// native owner stayed wedged in a driver call past the teardown
    /// deadline and could not hand the runtime back. The abandoned thread
    /// still holds it and drops it when the call completes.
    pub engine: Option<Engine<S>>,
    pub error: Option<BackendError>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceEvent {
    pub node: NodeId,
    pub configuration: NodeConfig,
    pub generation: u64,
    pub available: bool,
}
