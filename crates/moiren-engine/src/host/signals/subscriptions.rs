use moiren_signal::{LatestBlock, LatestValue, Shape, Subscriber};
use thiserror::Error;

use crate::meter::signal::{AudioWindow, ChannelLevel};
use crate::spectrum::SpectrumWindow;

pub type ManagedLevelTopic = LatestBlock<AudioWindow, ChannelLevel>;
pub type ManagedSpectrumTopic = LatestBlock<SpectrumWindow, f32>;

/// Control-side subscription handle shared by every managed signal flavor:
/// the owning generation plus one bus subscriber. It becomes stale when its
/// owner generation is replaced; staleness against later owner changes is
/// the flavor's per-read concern.
pub struct ManagedSubscription<T: Shape> {
    pub owner_generation: u64,
    pub subscriber: Subscriber<T>,
}

pub type ManagedLevelSubscription = ManagedSubscription<ManagedLevelTopic>;
pub type ManagedSignalSubscription = ManagedSubscription<LatestValue<f32>>;
pub type ManagedSpectrumSubscription = ManagedSubscription<ManagedSpectrumTopic>;

/// Why a managed subscription or control-side reader handle could not be
/// obtained. The context word is the fixed noun the older string error used,
/// so every `Display` sentence is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SubscriptionError {
    #[error("{topic} owner is closed")]
    Closed { topic: &'static str },
    #[error("{topic} is not prepared")]
    NotPrepared { topic: &'static str },
    #[error("{topic} is not active")]
    NotActive { topic: &'static str },
    #[error("{topic} is only available on Ducker")]
    NotSupported { topic: &'static str },
    #[error(transparent)]
    Bus(#[from] moiren_signal::SubscribeError),
}
