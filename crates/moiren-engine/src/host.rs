//! Non-RT managed project, resource and execution ownership.
mod backend;
mod edits;
mod model;
mod parameters;
mod preparation;
mod project;
mod retirement;
mod signals;
mod snapshot;
mod supervisor;

pub use backend::*;
pub use model::*;
pub use project::*;
pub use signals::{
    ManagedEffectiveSource, ManagedEffectiveSourceSubscription, ManagedLevelSubscription,
    ManagedLevelTopic, ManagedMediaFeed, ManagedPointSubscription, ManagedRecorderReader,
    ManagedReductionSource, ManagedReductionSubscription, ManagedSignalSubscription,
    ManagedSpectrumSubscription, ManagedSpectrumTopic, RecorderLease, SubscriptionError,
};
pub use snapshot::*;

use crate::{
    processor::{PluginSettings, PreparedPluginInstance},
    sample::ProcessingSample,
};
use moiren_core::{graph::NodeId, protocol::ParamValue};
use std::{
    marker::PhantomData,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::JoinHandle,
    time::Duration,
};

/// Optional control-side host owning split plugin lifecycles (e.g., an STA
/// GUI thread holding plugin controllers while handing audio halves to the engine).
pub trait PluginLifecycleHost: Send + Sync {
    fn instantiate(
        &self,
        node: NodeId,
        settings: &PluginSettings,
        sample_rate: f64,
        max_block_frames: usize,
        cancel: &CancellationToken,
    ) -> Result<PreparedPluginInstance, moiren_plugins::PluginError>;
}

#[derive(Clone)]
pub struct HostConfig {
    pub command_capacity: usize,
    pub receipt_capacity: usize,
    pub cleanup_capacity: usize,
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_parameters: usize,
    pub signal_bindings: usize,
    pub signals: moiren_signal::BusConfig,
    pub poll_interval: Duration,
    pub plugin_host: Option<Arc<dyn PluginLifecycleHost>>,
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("command_capacity", &self.command_capacity)
            .field("receipt_capacity", &self.receipt_capacity)
            .field("cleanup_capacity", &self.cleanup_capacity)
            .field("max_nodes", &self.max_nodes)
            .field("max_edges", &self.max_edges)
            .field("max_parameters", &self.max_parameters)
            .field("signal_bindings", &self.signal_bindings)
            .field("signals", &self.signals)
            .field("poll_interval", &self.poll_interval)
            .field("plugin_host", &self.plugin_host.is_some())
            .finish()
    }
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            command_capacity: 64,
            receipt_capacity: 256,
            cleanup_capacity: 4,
            max_nodes: 128,
            max_edges: 512,
            max_parameters: 2048,
            signal_bindings: 256,
            signals: moiren_signal::BusConfig {
                max_topics: 256,
                ..Default::default()
            },
            poll_interval: Duration::from_millis(5),
            plugin_host: None,
        }
    }
}
impl HostConfig {
    pub(crate) fn validate_project(&self, project: &EngineProject) -> Result<(), ProjectError> {
        if project.graph.nodes().len() > self.max_nodes
            || project.graph.edges().len() > self.max_edges
            || project.parameters.len() > self.max_parameters
        {
            return Err(ProjectError::Capacity);
        }
        project.validate()?;
        if project.parameter_values().len() > self.max_parameters {
            return Err(ProjectError::Capacity);
        }
        Ok(())
    }
}

pub(crate) enum Command {
    Edit {
        expected: Option<EditBasis>,
        edit: edits::Edit,
        receipt: Arc<ReceiptCell<EditOutcome>>,
    },
    Parameter {
        id: u64,
        target: ParameterTarget,
        value: ParamValue,
        timing: ParameterTiming,
        ramp_frames: u32,
        receipt: ParameterReceipt,
    },
}
pub(crate) struct Shared {
    host_id: HostId,
    closing: AtomicBool,
    snapshot: Mutex<ProjectSnapshot>,
    wake_lock: Mutex<()>,
    wake: Condvar,
    permits: Arc<AtomicUsize>,
    parameter_ids: AtomicU64,
    signals: Arc<signals::SignalHub>,
    plugin_host: Option<Arc<dyn PluginLifecycleHost>>,
}
impl Shared {
    pub(crate) fn notify(&self) {
        self.wake.notify_all();
    }
    pub(crate) fn next_parameter_id(&self) -> Option<u64> {
        self.parameter_ids
            .try_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .ok()
    }
}

/// Unique non-RT lifecycle owner. Drop cancels preparation, stops native owners,
/// joins workers and finishes control/plan/signal reclamation before returning.
/// When released inside its own edit callback, closure happens after that
/// callback returns; the coordinator cannot synchronously join itself.
pub struct EngineHost<S: ProcessingSample = f64> {
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    worker: Option<JoinHandle<()>>,
    config: HostConfig,
    marker: PhantomData<S>,
}
impl<S: ProcessingSample> EngineHost<S> {
    pub fn open(
        config: HostConfig,
        project: EngineProject,
        backend: impl EngineBackend<S>,
    ) -> Result<Self, HostError> {
        if config.command_capacity == 0
            || config.receipt_capacity == 0
            || config.cleanup_capacity < 4
            || config.max_nodes == 0
            || config.max_edges == 0
            || config.max_parameters == 0
            || config.signal_bindings == 0
            || config.poll_interval.is_zero()
            || config.poll_interval > Duration::from_secs(1)
        {
            return Err(HostError::InvalidConfig);
        }
        config.validate_project(&project)?;
        let signals = Arc::new(signals::SignalHub::new(config.signals)?);
        let host_id = HostId::allocate()?;
        let shared = Arc::new(Shared {
            host_id,
            closing: AtomicBool::new(false),
            snapshot: Mutex::new(ProjectSnapshot {
                host_id,
                desired: Arc::new(project),
                active: None,
                state: HostSnapshot {
                    host: HostState::Opening,
                    execution: ExecutionState::Dormant,
                    desired_revision: 1,
                    active_revision: None,
                    plan_revision: None,
                    owner_generation: 0,
                    resource_generation: 0,
                    timeline: None,
                    update: UpdateState::Idle,
                    fault: None,
                    plugin_faults: Default::default(),
                    plugin_init_failures: Default::default(),
                    cleanup_error: None,
                },
            }),
            wake_lock: Mutex::new(()),
            wake: Condvar::new(),
            permits: Arc::new(AtomicUsize::new(0)),
            parameter_ids: AtomicU64::new(1),
            signals,
            plugin_host: config.plugin_host.clone(),
        });
        let (commands, receiver) = mpsc::sync_channel(config.command_capacity);
        let worker = supervisor::spawn(
            config.clone(),
            Arc::clone(&shared),
            receiver,
            Arc::new(backend),
        )?;
        Ok(Self {
            shared,
            commands,
            worker: Some(worker),
            config,
            marker: PhantomData,
        })
    }
    pub fn control(&self) -> EngineControl {
        EngineControl {
            shared: Arc::clone(&self.shared),
            commands: self.commands.clone(),
            receipt_capacity: self.config.receipt_capacity,
        }
    }
    pub fn observer(&self) -> EngineObserver {
        EngineObserver {
            shared: Arc::clone(&self.shared),
        }
    }
    /// Managed media endpoint of a playlist node; see
    /// [`EngineObserver::media_feed`].
    pub fn media_feed(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedMediaFeed, SubscriptionError> {
        self.observer().media_feed(node)
    }
}
impl<S: ProcessingSample> Drop for EngineHost<S> {
    fn drop(&mut self) {
        let gate = self
            .shared
            .wake_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.shared.closing.store(true, Ordering::Release);
        drop(gate);
        self.shared.notify();
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != std::thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

/// Cloneable command endpoint. Retaining it never keeps audio execution alive.
#[derive(Clone)]
pub struct EngineControl {
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    receipt_capacity: usize,
}
impl EngineControl {
    pub fn parameter(
        &self,
        target: ParameterTarget,
        value: ParamValue,
        timing: ParameterTiming,
        ramp_frames: u32,
    ) -> Result<ParameterReceipt, HostError> {
        if self.shared.closing.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }
        let receipt = ParameterReceipt {
            cell: ReceiptCell::reserve(
                ParameterOutcome::Queued,
                &self.shared.permits,
                self.receipt_capacity,
            )?,
        };
        let id = self
            .shared
            .next_parameter_id()
            .ok_or(HostError::IdentityExhausted)?;
        self.send(Command::Parameter {
            id,
            target,
            value,
            timing,
            ramp_frames,
            receipt: receipt.clone(),
        })?;
        Ok(receipt)
    }
    fn send(&self, command: Command) -> Result<(), HostError> {
        let _gate = self
            .shared
            .wake_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if self.shared.closing.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => HostError::Capacity,
                mpsc::TrySendError::Disconnected(_) => HostError::Closed,
            })?;
        self.shared.notify();
        Ok(())
    }
}

/// Read-only snapshots/subscriptions survive the lifecycle owner for diagnostics.
#[derive(Clone)]
pub struct EngineObserver {
    shared: Arc<Shared>,
}
impl EngineObserver {
    /// Read project content and its matching runtime metadata in one operation.
    /// Separate calls to `project()` and `snapshot()` can observe different
    /// publications even though each call is individually consistent.
    pub fn read(&self) -> ProjectSnapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
    pub fn snapshot(&self) -> HostSnapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .state
            .clone()
    }
    pub fn project(&self) -> EngineProject {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .desired
            .as_ref()
            .clone()
    }
    pub fn subscribe_compressor(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedSignalSubscription, SubscriptionError> {
        self.shared.signals.subscribe_compressor(node)
    }
    /// Topic identities for confirmed dynamics nodes. Unsubscribed sources are idle.
    pub fn gain_reduction_sources(
        &self,
    ) -> Arc<std::collections::BTreeMap<moiren_core::graph::NodeId, ManagedReductionSource>> {
        self.shared.signals.gain_reduction_sources()
    }
    /// Topic identities for confirmed dynamics nodes' observed detector
    /// source (read-only; the request lives in the node settings). Unsubscribed
    /// sources are idle.
    pub fn effective_sources(
        &self,
    ) -> Arc<std::collections::BTreeMap<moiren_core::graph::NodeId, ManagedEffectiveSource>> {
        self.shared.signals.effective_sources()
    }
    pub fn subscribe_level(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedLevelSubscription, SubscriptionError> {
        self.shared.signals.subscribe_level(node)
    }
    pub fn subscribe_spectrum(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedSpectrumSubscription, SubscriptionError> {
        self.shared.signals.subscribe_spectrum(node)
    }
    pub fn recorder_reader(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedRecorderReader, SubscriptionError> {
        self.shared.signals.recorder_reader(node)
    }
    pub fn media_feed(
        &self,
        node: moiren_core::graph::NodeId,
    ) -> Result<ManagedMediaFeed, SubscriptionError> {
        self.shared.signals.media_feed(node)
    }
}
