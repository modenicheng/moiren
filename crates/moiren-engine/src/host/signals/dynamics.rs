use std::sync::Weak;

use moiren_core::graph::{NodeId, NodeKind};
use moiren_signal::{LatestValue, PublisherStatus, Subscriber, Topic};

use super::{SignalHub, SubscriptionError};
use crate::{
    host::NodeConfig,
    processor::{DynamicsPoint, EffectiveSource},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReductionKind {
    Compressor,
    Gate,
    Expander,
    Ducker,
    Limiter,
}

impl ReductionKind {
    pub(super) fn family(self) -> &'static str {
        match self {
            Self::Compressor => "compressor",
            Self::Gate => "gate",
            Self::Expander => "expander",
            Self::Ducker => "ducker",
            Self::Limiter => "limiter",
        }
    }

    pub(super) fn of(config: &NodeConfig) -> Option<Self> {
        match config {
            NodeConfig::Compressor(_) => Some(Self::Compressor),
            NodeConfig::Gate(_) => Some(Self::Gate),
            NodeConfig::Expander(_) => Some(Self::Expander),
            NodeConfig::Ducker(_) => Some(Self::Ducker),
            NodeConfig::Limiter(_) => Some(Self::Limiter),
            _ => None,
        }
    }
}

/// One confirmed node's reduction topic. Holding it does not create demand.
#[derive(Debug, Clone)]
pub struct ManagedReductionSource {
    pub(super) hub: Weak<SignalHub>,
    pub(super) node: NodeId,
    pub(super) kind: ReductionKind,
    pub(super) topic: Topic<LatestValue<f32>>,
}

impl PartialEq for ManagedReductionSource {
    fn eq(&self, other: &Self) -> bool {
        self.topic == other.topic
    }
}

impl Eq for ManagedReductionSource {}

impl ManagedReductionSource {
    pub fn kind(&self) -> NodeKind {
        match self.kind {
            ReductionKind::Compressor => NodeKind::Compressor,
            ReductionKind::Gate => NodeKind::Gate,
            ReductionKind::Expander => NodeKind::Expander,
            ReductionKind::Ducker => NodeKind::Ducker,
            ReductionKind::Limiter => NodeKind::Limiter,
        }
    }

    /// Subscribe off RT. Only publications after this demand count as readings.
    pub fn subscribe(&self) -> Result<ManagedReductionSubscription, SubscriptionError> {
        self.subscribe_reading(false)
    }

    /// Post-filter sidechain peak for the block, in linear amplitude (not dB).
    /// Only Ducker publishes this additional reading.
    pub fn subscribe_detector_level(
        &self,
    ) -> Result<ManagedReductionSubscription, SubscriptionError> {
        if self.kind != ReductionKind::Ducker {
            return Err(SubscriptionError::NotSupported {
                topic: "detector level",
            });
        }
        self.subscribe_reading(true)
    }

    /// Demand atomic detector/attenuation pairs independently of the legacy
    /// block-end meter. Do not replay a point from before this subscription.
    pub fn subscribe_work_point(&self) -> Result<ManagedPointSubscription, SubscriptionError> {
        let hub = self
            .hub
            .upgrade()
            .ok_or(SubscriptionError::Closed { topic: "dynamics" })?;
        let mut guard = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        let dir = &mut *guard;
        if dir.active_reductions.get(&self.node) != Some(self) {
            return Err(SubscriptionError::NotActive {
                topic: "dynamics signal",
            });
        }
        let topic =
            dir.work_points
                .get(&(self.node, self.kind))
                .ok_or(SubscriptionError::NotActive {
                    topic: "work point",
                })?;
        let subscriber = dir
            .bus
            .subscribe(topic, Default::default())
            .map_err(SubscriptionError::Bus)?;
        Ok(ManagedPointSubscription {
            subscriber,
            after_sequence: topic.stats().attempts,
        })
    }

    fn subscribe_reading(
        &self,
        detector: bool,
    ) -> Result<ManagedReductionSubscription, SubscriptionError> {
        let hub = self.hub.upgrade().ok_or(SubscriptionError::Closed {
            topic: "gain reduction",
        })?;
        let mut dir = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        if dir.active_reductions.get(&self.node) != Some(self) {
            return Err(SubscriptionError::NotActive {
                topic: "gain reduction signal",
            });
        }
        let dir = &mut *dir;
        let topic = if detector {
            dir.detector_levels
                .get(&self.node)
                .ok_or(SubscriptionError::NotActive {
                    topic: "detector level",
                })?
        } else {
            &self.topic
        };
        let subscriber = dir
            .bus
            .subscribe(topic, Default::default())
            .map_err(SubscriptionError::Bus)?;
        // Latest subscriptions can be seeded while other readers have demand.
        // Capture the watermark after subscribing to exclude that replay.
        let after_sequence = topic.stats().attempts;
        Ok(ManagedReductionSubscription {
            subscriber,
            after_sequence,
        })
    }
}

pub(crate) type PointSignal = LatestValue<Option<DynamicsPoint>>;

pub struct ManagedPointSubscription {
    subscriber: Subscriber<PointSignal>,
    after_sequence: u64,
}

impl ManagedPointSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    /// No message leaves a still-fresh point alone. A published `None` clears
    /// it immediately (silence, disconnected external key, or bypass).
    pub fn read_latest(&mut self) -> Option<Option<DynamicsPoint>> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present() && message.meta.sequence > self.after_sequence)
            .then_some(message.value)
    }
}

/// Control-side reader of nonnegative dB attenuation, or linear peak when
/// obtained from `subscribe_detector_level`.
pub struct ManagedReductionSubscription {
    subscriber: Subscriber<LatestValue<f32>>,
    after_sequence: u64,
}

impl ManagedReductionSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    pub fn read_latest(&mut self) -> Option<f32> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present()
            && message.meta.sequence > self.after_sequence
            && message.value.is_finite()
            && message.value >= 0.0)
            .then_some(message.value)
    }
}

/// One confirmed node's effective-source topic, parallel to its reduction
/// topic (design 27, R-da): same family segment, separate payload, so the
/// two subscriptions of one node never share a topic. Holding it does not
/// create demand.
#[derive(Debug, Clone)]
pub struct ManagedEffectiveSource {
    pub(super) hub: Weak<SignalHub>,
    pub(super) node: NodeId,
    pub(super) kind: ReductionKind,
    pub(super) topic: Topic<LatestValue<EffectiveSource>>,
}

impl PartialEq for ManagedEffectiveSource {
    fn eq(&self, other: &Self) -> bool {
        self.topic == other.topic
    }
}

impl Eq for ManagedEffectiveSource {}

impl ManagedEffectiveSource {
    pub fn kind(&self) -> NodeKind {
        match self.kind {
            ReductionKind::Compressor => NodeKind::Compressor,
            ReductionKind::Gate => NodeKind::Gate,
            ReductionKind::Expander => NodeKind::Expander,
            ReductionKind::Ducker => NodeKind::Ducker,
            ReductionKind::Limiter => NodeKind::Limiter,
        }
    }

    /// Subscribe off RT. Only publications after this demand count as readings.
    pub fn subscribe(&self) -> Result<ManagedEffectiveSourceSubscription, SubscriptionError> {
        let hub = self.hub.upgrade().ok_or(SubscriptionError::Closed {
            topic: "effective source",
        })?;
        let mut dir = hub.directory.lock().unwrap_or_else(|p| p.into_inner());
        if dir.active_effective_sources.get(&self.node) != Some(self) {
            return Err(SubscriptionError::NotActive {
                topic: "effective source signal",
            });
        }
        let subscriber = dir
            .bus
            .subscribe(&self.topic, Default::default())
            .map_err(SubscriptionError::Bus)?;
        // Latest subscriptions can be seeded while other readers have demand.
        // Capture the watermark after subscribing to exclude that replay.
        let after_sequence = self.topic.stats().attempts;
        Ok(ManagedEffectiveSourceSubscription {
            subscriber,
            after_sequence,
        })
    }
}

/// Control-side reader of the detector source a dynamics kernel actually
/// used at the end of a DSP block.
pub struct ManagedEffectiveSourceSubscription {
    subscriber: Subscriber<LatestValue<EffectiveSource>>,
    after_sequence: u64,
}

impl ManagedEffectiveSourceSubscription {
    pub fn publisher_present(&self) -> bool {
        self.subscriber.status().publisher == PublisherStatus::Bound
    }

    pub fn read_latest(&mut self) -> Option<EffectiveSource> {
        let message = self.subscriber.read_latest()?;
        (self.publisher_present() && message.meta.sequence > self.after_sequence)
            .then_some(message.value)
    }
}
