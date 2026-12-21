use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use moiren_core::{
    graph::GraphError,
    protocol::{ControlReply, ReplyCode},
};
use thiserror::Error;

use super::{BackendError, EditBasis, OwnerTimeline, ProjectError};
use crate::{
    compiler::{CompileError, UpdateCompileError},
    runtime::{PlanSwapError, SignalAttachError},
    spectrum::SpectrumError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostState {
    Opening,
    Open,
    Closing,
    Closed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionState {
    Dormant,
    Preparing,
    Running,
    WaitingForResources,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnostic {
    Backend(BackendError),
    Compile(CompileReason),
    Fault(FaultReason),
}

/// Typed reason a prepared graph was rejected: the compile, spectrum, signal
/// or swap step that refused it. Every variant's `Display` is the exact
/// sentence the wrapped error rendered before, so service-side fault causes
/// and logs keep their wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CompileReason {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Compile(#[from] CompileError),
    #[error(transparent)]
    Spectrum(#[from] SpectrumError),
    #[error(transparent)]
    SignalAttach(#[from] SignalAttachError),
    #[error(transparent)]
    Swap(#[from] PlanSwapError),
}

impl From<UpdateCompileError> for CompileReason {
    fn from(error: UpdateCompileError) -> Self {
        match error {
            UpdateCompileError::Compile(error) => Self::Compile(error),
            UpdateCompileError::Swap(error) => Self::Swap(error),
        }
    }
}

/// Typed reason the host stopped on an internal invariant. The variants keep
/// the previous English sentences verbatim for logs and fault-cause lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FaultReason {
    #[error("preparation worker panicked")]
    PreparationPanicked,
    #[error("backend bound a host-owned builtin processor")]
    BackendBoundHostProcessor,
    #[error("compatible preparation replaced the native transport")]
    TransportReplacedOnUpdate,
    #[error("initial preparation omitted transport")]
    MissingInitialTransport,
    #[error("graph revision exhausted")]
    GraphRevisionExhausted,
    #[error("project edit panicked")]
    ProjectEditPanicked,
    #[error("resource monitor panicked")]
    ResourceMonitorPanicked,
    #[error("resource generation exhausted")]
    ResourceGenerationExhausted,
    #[error("retirement has no matching candidate")]
    RetirementWithoutCandidate,
    #[error("retirement revision mismatch")]
    RetirementRevisionMismatch,
    #[error("plan revision exhausted")]
    PlanRevisionExhausted,
    #[error("owner identity exhausted")]
    OwnerIdentityExhausted,
    #[error("parameter intent identity exhausted")]
    ParameterIntentExhausted,
    #[error("host identity capacity exhausted")]
    HostIdentityExhausted,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Preparing(u64),
    Pending(u64),
    Blocked {
        graph_revision: u64,
        reason: Diagnostic,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSnapshot {
    pub host: HostState,
    pub execution: ExecutionState,
    pub desired_revision: u64,
    pub active_revision: Option<u64>,
    pub plan_revision: Option<u64>,
    pub owner_generation: u64,
    pub resource_generation: u64,
    pub timeline: Option<OwnerTimeline>,
    pub update: UpdateState,
    pub fault: Option<Diagnostic>,
    /// Failed process blocks for each plugin in the confirmed plan.
    pub plugin_faults: std::collections::BTreeMap<moiren_core::graph::NodeId, u64>,
    /// Plugin instances whose initialization failed in the confirmed plan.
    pub plugin_init_failures: std::collections::BTreeMap<moiren_core::graph::NodeId, String>,
    pub cleanup_error: Option<BackendError>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EditOutcome {
    Queued,
    Accepted {
        graph_revision: u64,
    },
    Activated {
        graph_revision: u64,
        plan_revision: Option<u64>,
    },
    Superseded {
        by_graph_revision: u64,
    },
    Rejected(ProjectError),
    Conflict {
        expected: EditBasis,
        actual: EditBasis,
    },
    Closed,
}
impl EditOutcome {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Queued | Self::Accepted { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParameterFailure {
    InvalidTarget,
    InvalidValue,
    TargetRemoved,
    StaleEpoch,
    Runtime(ReplyCode),
    Capacity,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParameterOutcome {
    Queued,
    Accepted,
    Applied(ControlReply),
    Rejected(ParameterFailure),
    Superseded,
    Closed,
}
impl ParameterOutcome {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Queued | Self::Accepted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterTiming {
    NextBlock,
    Frame { epoch: u64, frame: u64 },
}

#[derive(Debug, Error)]
pub enum HostError {
    #[error("host is closed")]
    Closed,
    #[error("host command/receipt capacity exhausted")]
    Capacity,
    #[error("host identity capacity exhausted")]
    IdentityExhausted,
    #[error("invalid host capacity or poll interval")]
    InvalidConfig,
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// The host signal bus could not be created.
    #[error("could not start host worker: {0}")]
    Signal(#[from] moiren_signal::RegisterError),
    /// A host control, preparation or cleanup worker could not be spawned.
    #[error("could not start host worker: {0}")]
    Worker(#[from] std::io::Error),
}

impl PartialEq for HostError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Closed, Self::Closed)
            | (Self::Capacity, Self::Capacity)
            | (Self::IdentityExhausted, Self::IdentityExhausted)
            | (Self::InvalidConfig, Self::InvalidConfig) => true,
            (Self::Project(left), Self::Project(right)) => left == right,
            (Self::Signal(left), Self::Signal(right)) => left == right,
            (Self::Worker(left), Self::Worker(right)) => {
                left.kind() == right.kind() && left.to_string() == right.to_string()
            }
            _ => false,
        }
    }
}

pub(crate) struct ReceiptCell<Outcome> {
    outcome: Mutex<Outcome>,
    wake: Condvar,
    permits: Arc<AtomicUsize>,
}
impl<Outcome: Clone> ReceiptCell<Outcome> {
    pub(crate) fn reserve(
        initial: Outcome,
        permits: &Arc<AtomicUsize>,
        capacity: usize,
    ) -> Result<Arc<Self>, HostError> {
        permits
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                if count < capacity {
                    count.checked_add(1)
                } else {
                    None
                }
            })
            .map_err(|_| HostError::Capacity)?;
        Ok(Arc::new(Self {
            outcome: Mutex::new(initial),
            wake: Condvar::new(),
            permits: Arc::clone(permits),
        }))
    }
    pub(crate) fn set(&self, outcome: Outcome) {
        *self
            .outcome
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = outcome;
        self.wake.notify_all();
    }
    fn get(&self) -> Outcome {
        self.outcome
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
    fn wait(&self, timeout: Duration, terminal: impl Fn(&Outcome) -> bool) -> Outcome {
        let outcome = self
            .outcome
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (outcome, _) = self
            .wake
            .wait_timeout_while(outcome, timeout, |outcome| !terminal(outcome))
            .unwrap_or_else(|poison| poison.into_inner());
        outcome.clone()
    }
}
impl<Outcome> Drop for ReceiptCell<Outcome> {
    fn drop(&mut self) {
        self.permits.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct EditReceipt<T = ()> {
    pub(crate) cell: Arc<ReceiptCell<EditOutcome>>,
    pub(crate) result: Arc<Mutex<Option<T>>>,
}
impl<T> Clone for EditReceipt<T> {
    fn clone(&self) -> Self {
        Self {
            cell: Arc::clone(&self.cell),
            result: Arc::clone(&self.result),
        }
    }
}
impl<T> EditReceipt<T> {
    pub fn outcome(&self) -> EditOutcome {
        self.cell.get()
    }
    pub fn wait(&self, timeout: Duration) -> EditOutcome {
        self.cell.wait(timeout, EditOutcome::is_terminal)
    }
    /// Available after project acceptance, even if that plan never becomes
    /// active. Queued, rejected and conflicting edits do not expose a result.
    pub fn result(&self) -> Option<T>
    where
        T: Clone,
    {
        if matches!(
            self.cell.get(),
            EditOutcome::Queued | EditOutcome::Rejected(_) | EditOutcome::Conflict { .. }
        ) {
            return None;
        }
        self.result
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}
#[derive(Clone)]
pub struct ParameterReceipt {
    pub(crate) cell: Arc<ReceiptCell<ParameterOutcome>>,
}
impl ParameterReceipt {
    pub fn outcome(&self) -> ParameterOutcome {
        self.cell.get()
    }
    pub fn wait(&self, timeout: Duration) -> ParameterOutcome {
        self.cell.wait(timeout, ParameterOutcome::is_terminal)
    }
}
