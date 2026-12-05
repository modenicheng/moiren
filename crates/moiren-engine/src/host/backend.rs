use std::{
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

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BackendError {
    #[error("resource unavailable: {0}")]
    ResourceUnavailable(String),
    /// The endpoint's device is gone: it was removed, disabled, or its audio
    /// infrastructure stopped while the owner was running. Absence-class
    /// (issue #105 runtime unplug): unlike [`BackendError::ResourceUnavailable`]
    /// this is not a blocked preparation — the owning backend re-prepares at
    /// once and degrades the missing endpoint to a null stream, and a
    /// prepare/open that fails this way still reports waiting-for-resources.
    #[error("resource absent: {0}")]
    ResourceAbsent(String),
    #[error("unsupported backend configuration: {0}")]
    Unsupported(String),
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
    #[error("device streams could not be opened: {0:?}")]
    StreamOpenFailures(Arc<[StreamOpenFailure]>),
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
        match self {
            Self::ResourceUnavailable(_) | Self::ResourceAbsent(_) => true,
            Self::StreamOpenFailures(failures) => {
                !failures.is_empty()
                    && failures
                        .iter()
                        .all(|failure| failure.reason.is_resource_wait())
            }
            _ => false,
        }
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
