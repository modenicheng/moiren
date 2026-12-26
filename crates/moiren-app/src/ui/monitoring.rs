//! Visible, session-scoped source/output Peak and RMS observations.
//!
//! Legacy source/output topics and managed per-node topics share lifecycle
//! validation and display envelopes.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use moiren_core::graph::NodeId;
use moiren_engine::meter::signal::{AudioWindow, ChannelLevel};
use moiren_i18n::t;

use crate::service::{
    AppHandle, AppSnapshot, InputSelection, LevelLease, LevelSource, SessionGeneration,
    SessionPhase,
};

/// A complete window must keep arriving; a retained value is not proof that
/// the audio thread or publisher is still advancing.
const STALE_AFTER: Duration = Duration::from_millis(500);

/// The last tick of the shared meter scale, kept in lockstep with the final
/// `FaderScale::ANCHORS` entry (a test pins the two together). Below the tick
/// the painted track tail is amplitude-linear, so readings this far down have
/// effectively reached the bottom edge.
#[cfg(test)]
const SCALE_TICK_DB: f32 = -72.;

/// The level readout and its animation must reach silence together. This
/// is a display threshold, not a gate on the audio or an editable gain.
pub(super) const METER_FLOOR_DB: f32 = -120.;

/// Spectrum curves use their own vertical range and rest threshold.
pub(super) const SPECTRUM_FLOOR_DB: f32 = -96.;

mod ballistics;
mod display;
mod effective_source;
#[cfg(test)]
mod effective_source_tests;
pub(crate) mod observation;
pub(crate) mod perf;
mod reduction;
#[cfg(test)]
mod reduction_tests;
pub(crate) mod runtime;
mod spectrum;
mod table;
use crate::project::MeterDisplayPreferences;
#[cfg(test)]
use ballistics::ChannelBallistics;
#[cfg(test)]
use ballistics::{PEAK_HOLD, RMS_INTEGRATION};
pub(crate) use display::{ClipLatch, MeterDisplay};
pub(crate) use effective_source::EffectiveSources;
pub(crate) use observation::ObservationSnapshot;
pub(crate) use reduction::{DetectorLevels, NodeReductions};
pub(crate) use spectrum::{
    NodeSpectra, SpectrumCurve, SpectrumPeakHold, SpectrumSmoothing, SpectrumViewOptions,
};
#[cfg(test)]
use table::SUBSCRIPTION_GRACE;
use table::{SubscriptionTable, TopicSubscription};

/// Ballistics-processed presentation reading for one channel: the moving
/// peak-programme bar fill, the held recent-maximum marker, and the smoothed
/// RMS body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DisplayLevel {
    pub(crate) bar: f32,
    pub(crate) marker: f32,
    pub(crate) rms: f32,
}

/// Why a meter or spectrum subscription sits in the error state. The payload
/// is diagnostic data (a topic-infrastructure Display string), never rendered
/// text: the sentence is chosen and translated at paint time by
/// [`MeterStatus::text`], so a locale switch re-renders instead of freezing
/// the wording captured when the fault happened (design 21 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MeterFault {
    /// The subscription request was refused before reaching the topic
    /// (mailbox busy, service exiting or disconnected).
    SubscribeFailed,
    /// Handing the subscriber over failed; the topic infrastructure's
    /// Display string (topic name, cause) is kept as diagnostic data.
    TakeFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MeterStatus {
    Hidden,
    Stopped,
    NotAvailable,
    Waiting,
    Live,
    Stale,
    NoPublisher,
    Error(MeterFault),
}

impl MeterStatus {
    /// Paint-time rendering of the status line: fixed states translate their
    /// catalog keys here, and a fault renders its family sentence around the
    /// stored diagnostic payload. The meter family owns the only text paint
    /// path today (the graph node inspector); the spectrum family stores the
    /// same fault type but is never rendered as text.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Hidden => t!("Hidden").to_string(),
            Self::Stopped => t!("Stopped").to_string(),
            Self::NotAvailable => t!("Unavailable").to_string(),
            Self::Waiting => t!("Waiting for a complete window").to_string(),
            Self::Live => t!("Live").to_string(),
            Self::Stale => t!("No recent audio window").to_string(),
            Self::NoPublisher => t!("No publisher").to_string(),
            Self::Error(MeterFault::SubscribeFailed) => t!("Meter subscription failed").to_string(),
            Self::Error(MeterFault::TakeFailed(error)) => {
                t!("Meter subscription: %{error}", error = error).to_string()
            }
        }
    }
}

/// UI-owned subscriptions follow the actual visible monitoring demand. None
/// means unknown or unavailable; a real silent window remains Some with zeroes.
pub(crate) struct MeterSubscriptions {
    pub(crate) input: Option<[ChannelLevel; 2]>,
    pub(crate) output: Option<[ChannelLevel; 2]>,
    pub(crate) input_status: MeterStatus,
    pub(crate) output_status: MeterStatus,
    session: Option<(SessionGeneration, InputSelection)>,
    settings: MeterDisplayPreferences,
    input_subscription: Option<MeterSubscription>,
    output_subscription: Option<MeterSubscription>,
}

impl Default for MeterSubscriptions {
    fn default() -> Self {
        Self::new()
    }
}

impl MeterSubscriptions {
    pub(crate) fn new() -> Self {
        Self {
            input: None,
            output: None,
            input_status: MeterStatus::Stopped,
            output_status: MeterStatus::Stopped,
            session: None,
            settings: MeterDisplayPreferences::default(),
            input_subscription: None,
            output_subscription: None,
        }
    }

    /// Test visibility: whether the legacy capture-tap subscription is live.
    /// A managed strip renders from NodeMeters alone, so the tap must stay
    /// unsubscribed there even while its probe is on screen.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn input_subscribed(&self) -> bool {
        self.input_subscription.is_some()
    }

    /// Poll off the audio thread. The caller combines active page, window,
    /// minimization, and component visibility into `visible`.
    pub(crate) fn update(&mut self, snapshot: &AppSnapshot, visible: bool) -> bool {
        self.update_points(snapshot, visible, visible)
    }

    /// Source and output demand are independent: scrolling one observation
    /// point completely out of view releases only its own subscription.
    pub(crate) fn update_points(
        &mut self,
        snapshot: &AppSnapshot,
        input_visible: bool,
        output_visible: bool,
    ) -> bool {
        self.update_points_at(snapshot, input_visible, output_visible, Instant::now())
    }

    /// Ballistics-smoothed source reading for presentation; `None` exactly
    /// when the raw observation ([`Self::input`]) is unavailable.
    pub(crate) fn display_input(&self) -> Option<[DisplayLevel; 2]> {
        self.input_subscription
            .as_ref()
            .and_then(|subscription| stereo_display(subscription.display.levels()))
    }

    /// Whether every observed point is parked at the scale bottom, so the
    /// display stays current without animation frames. Unobserved points
    /// hold no subscription and cannot move anything.
    pub(crate) fn at_rest(&self) -> bool {
        [&self.input_subscription, &self.output_subscription]
            .into_iter()
            .all(|subscription| subscription.as_ref().is_none_or(MeterSubscription::at_rest))
    }

    /// Ballistics-smoothed output reading for presentation; `None` exactly
    /// when the raw observation ([`Self::output`]) is unavailable.
    pub(crate) fn display_output(&self) -> Option<[DisplayLevel; 2]> {
        self.output_subscription
            .as_ref()
            .and_then(|subscription| stereo_display(subscription.display.levels()))
    }

    fn update_points_at(
        &mut self,
        snapshot: &AppSnapshot,
        input_visible: bool,
        output_visible: bool,
        now: Instant,
    ) -> bool {
        let before = (
            self.input,
            self.output,
            self.input_status.clone(),
            self.output_status.clone(),
        );
        if (!input_visible && !output_visible) || snapshot.phase != SessionPhase::Running {
            self.clear();
            self.input_status = if input_visible {
                MeterStatus::Stopped
            } else {
                MeterStatus::Hidden
            };
            self.output_status = if output_visible {
                MeterStatus::Stopped
            } else {
                MeterStatus::Hidden
            };
        } else if let Some(spec) = snapshot.desired.as_ref() {
            if self.session.as_ref().is_none_or(|(generation, source)| {
                *generation != snapshot.generation || *source != spec.source
            }) {
                // Retained analysis demand can preserve a cached Latest block
                // across UI hide/show or session changes. A new subscription
                // therefore also fences every publication already attempted.
                self.clear();
                self.session = Some((snapshot.generation, spec.source.clone()));
            }
            // Which tap the running session feeds is a published fact
            // resolved by the service's meter registry from the active host
            // graph — a tone session has no observable input at all.
            let (input_topic, output_topic) = if snapshot.tone_session {
                (None, &snapshot.signal_topics.tone_output)
            } else {
                (
                    Some(&snapshot.signal_topics.monitor_input),
                    &snapshot.signal_topics.monitor_output,
                )
            };
            if !input_visible {
                self.input_subscription = None;
                self.input = None;
                self.input_status = MeterStatus::Hidden;
            } else if let Some(topic) = input_topic {
                ensure_subscription(&mut self.input_subscription, topic);
            } else {
                self.input_subscription = None;
                self.input = None;
                self.input_status = MeterStatus::NotAvailable;
            }
            if output_visible {
                ensure_subscription(&mut self.output_subscription, output_topic);
            } else {
                self.output_subscription = None;
                self.output = None;
                self.output_status = MeterStatus::Hidden;
            }
            // The legacy path shares the NodeMeters wake policy (see
            // `NodeMeters::update_at`): a publication alone must not wake
            // the interface, because a running stream keeps publishing
            // windows whose readings may not move — notifying on each would
            // repaint at the control-poll rate forever. The projection
            // comparison below returns true exactly when a raw reading or a
            // status did, which still wakes every lifecycle transition
            // (fresh subscription, stall, hide, stop).
            if let Some(subscription) = self.input_subscription.as_mut() {
                subscription.display.set_preferences(self.settings);
                subscription.poll(now);
                self.input = stereo_levels(subscription.display.raw_levels());
                self.input_status = subscription.display.status();
            }
            if let Some(subscription) = self.output_subscription.as_mut() {
                subscription.display.set_preferences(self.settings);
                subscription.poll(now);
                self.output = stereo_levels(subscription.display.raw_levels());
                self.output_status = subscription.display.status();
            }
        } else {
            self.clear();
            self.input_status = if input_visible {
                MeterStatus::NotAvailable
            } else {
                MeterStatus::Hidden
            };
            self.output_status = if output_visible {
                MeterStatus::NotAvailable
            } else {
                MeterStatus::Hidden
            };
        }
        before
            != (
                self.input,
                self.output,
                self.input_status.clone(),
                self.output_status.clone(),
            )
    }

    fn clear(&mut self) {
        self.input_subscription = None;
        self.output_subscription = None;
        self.session = None;
        self.input = None;
        self.output = None;
    }
}

fn ensure_subscription(subscription: &mut Option<MeterSubscription>, topic: &LevelSource) {
    if subscription
        .as_ref()
        .is_none_or(|current| current.topic != *topic)
    {
        *subscription = Some(MeterSubscription::new(topic.clone(), 2));
    }
}

fn stereo_levels(levels: Option<&[ChannelLevel]>) -> Option<[ChannelLevel; 2]> {
    let levels = levels?;
    let [left, right] = levels else {
        return None;
    };
    Some([*left, *right])
}

fn stereo_display(display: Option<&[DisplayLevel]>) -> Option<[DisplayLevel; 2]> {
    let levels = display?;
    let [left, right] = levels else {
        return None;
    };
    Some([*left, *right])
}

struct MeterSubscription {
    /// The stable subscription point this meter reads from (identity of
    /// the demand key).
    topic: LevelSource,
    /// This consumer's lease on the source: it holds this reader's engine
    /// subscription and counts toward the source's demand. Level windows
    /// are read through it directly — the relay's copy into an application
    /// topic is gone (decision D-4 route B).
    lease: Option<LevelLease>,
    /// The epoch of the installed engine subscription the lease reported
    /// last. The registry bumps the epoch when it re-subscribes (another
    /// node, a replaced owner generation), and a renewed engine topic
    /// restarts sequence numbering, so the fences reset with it.
    subscription_epoch: u64,
    sequence_fence: u64,
    last_window: Option<(u64, u64)>,
    channels: usize,
    /// Everything display-bearing about the meter — the raw reading, its
    /// ballistics-smoothed presentation, and the delivery bookkeeping
    /// (sequence fence, staleness, wake rule) both need. The subscription
    /// keeps only the source-side half: reading the lease's newest window
    /// and fencing it.
    display: MeterDisplay,
}

/// The per-node level table: one [`MeterSubscription`] per visible node
/// (outliving visibility by the shared grace window), plus the payload
/// state the lifecycle does not own — the clip latches, which survive even
/// an unsubscribed node, and the display preferences.
pub struct NodeMeters {
    /// Clip latches are fenced by the session generation alongside the
    /// table's own reset: they outlive subscriptions (and visibility), but
    /// not sessions.
    generation: Option<SessionGeneration>,
    settings: MeterDisplayPreferences,
    table: SubscriptionTable<MeterSubscription>,
    /// Each node's clip latch. The latch carries its own manual-reset
    /// timestamp, so the hold is judged live against the pump's clock and
    /// needs no second map of expiring reset entries.
    clips: BTreeMap<NodeId, ClipLatch>,
}

impl NodeMeters {
    pub(crate) fn new(handle: AppHandle) -> Self {
        Self {
            generation: None,
            settings: MeterDisplayPreferences::default(),
            table: SubscriptionTable::new(handle),
            clips: BTreeMap::new(),
        }
    }

    pub(crate) fn set_preferences(&mut self, settings: MeterDisplayPreferences) {
        self.settings = settings;
    }

    pub(crate) fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        self.update_at(snapshot, visible, Instant::now())
    }

    pub(crate) fn update_at(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
        now: Instant,
    ) -> bool {
        if self.generation != Some(snapshot.generation) {
            // A manual reset belongs to the latch it cleared: a new session
            // generation starts over, with nothing to hold back.
            self.clips.clear();
            self.generation = Some(snapshot.generation);
        }
        let resolve = |id: NodeId| {
            let topic = snapshot.signal_topics.node_levels.get(&id)?;
            // The window layout rides with the node: a channel-count
            // change is part of the demand key, and rebuilds exactly like a
            // topic change does.
            let channels = snapshot
                .graph
                .graph
                .get_node(id)
                .ok()
                .map(|node| node.channels())?;
            Some((topic.clone(), channels))
        };
        let (settings, table) = (&self.settings, &mut self.table);
        let mut changed = table.update_at(snapshot, visible, settings, resolve, now);
        // Clip latches outlive the running phase and the visible set — a
        // node keeps its latch while its subscription is between graces —
        // but only while the node exists, and a rebuilt subscription
        // (fresh topic or channel width) starts the latch over.
        self.clips
            .retain(|id, _| snapshot.graph.node(*id).is_some());
        for id in self.table.take_rebuilt() {
            self.clips.remove(&id);
        }
        // Only a freshly published window may latch a clip: observing the
        // persisted reading between windows would re-latch a manually reset
        // latch while the stream stalls. A manually reset latch also
        // refuses to re-latch for [`display::CLIP_RESET_HOLD`], so a stream that is
        // still overloading cannot relight the lamp in the instant after
        // the click.
        for (id, subscription) in self.table.iter() {
            if subscription.display.took_window()
                && let Some(levels) = subscription.display.raw_levels()
            {
                // The latch is looked up by its node key while the peaks
                // borrow the stored reading, so the two borrows stay
                // disjoint and nothing is copied per pump (HC-14).
                let latch = self.clips.entry(*id).or_default();
                changed |= latch.observe(levels.len(), |index| levels[index].peak, now);
            }
        }
        changed
    }

    /// Whether every observed node is parked at the scale bottom, so the
    /// display stays current without animation frames.
    pub(crate) fn at_rest(&self) -> bool {
        self.table.values().all(MeterSubscription::at_rest)
    }

    /// Ballistics-smoothed stereo projection for presentation.
    pub(crate) fn levels(&self, id: NodeId) -> Option<[DisplayLevel; 2]> {
        let levels: &[DisplayLevel; 2] = self.channel_levels(id)?.try_into().ok()?;
        Some(*levels)
    }

    /// Ballistics-smoothed per-channel readings for presentation.
    pub(crate) fn channel_levels(&self, id: NodeId) -> Option<&[DisplayLevel]> {
        self.table
            .get(id)
            .and_then(|subscription| subscription.display.levels())
    }

    /// Test-only read of a node's raw channel levels; production readers go
    /// through the per-page projections.
    #[cfg(test)]
    pub(crate) fn raw_levels(&self, id: NodeId) -> Option<&[ChannelLevel]> {
        self.table
            .get(id)
            .and_then(|subscription| subscription.display.raw_levels())
    }

    pub(crate) fn status(&self, id: NodeId) -> MeterStatus {
        self.table
            .get(id)
            .map(|subscription| subscription.display.status())
            .unwrap_or(MeterStatus::Waiting)
    }

    pub(crate) fn clips(&self, id: NodeId) -> [bool; 2] {
        let clips = self.channel_clips(id);
        [
            clips.first().copied().unwrap_or(false),
            clips.get(1).copied().unwrap_or(false),
        ]
    }

    pub(crate) fn channel_clips(&self, id: NodeId) -> &[bool] {
        self.clips
            .get(&id)
            .map(ClipLatch::clips)
            .unwrap_or_default()
    }

    /// Clear one node's clip latches by hand. The clear is acknowledged
    /// before this returns, and the node refuses to re-latch for
    /// [`display::CLIP_RESET_HOLD`], so an ongoing overload cannot undo the click
    /// faster than the user can see it. Takes the reset's instant so tests
    /// can drive the hold; the click handler passes the live clock.
    pub(crate) fn reset_clip_at(&mut self, id: NodeId, now: Instant) {
        // The entry is materialized even for a node holding no latch yet:
        // the reset's hold is a fact about the node, independent of
        // whether a latch existed to clear.
        self.clips.entry(id).or_default().reset(now);
    }

    /// Whether `id`'s manual reset still holds its latch off at `now`.
    #[cfg(test)]
    pub(crate) fn clip_reset_held(&self, id: NodeId, now: Instant) -> bool {
        self.clips.get(&id).is_some_and(|latch| latch.held(now))
    }
}

impl TopicSubscription for MeterSubscription {
    /// The level source plus the node's channel width: the pair a window
    /// must match, so either changing mid-session rebuilds in place.
    type Topic = (LevelSource, usize);
    /// The display preferences the ballistics follow, applied before every
    /// poll.
    type Context = MeterDisplayPreferences;

    fn build(_handle: AppHandle, topic: &Self::Topic, settings: &MeterDisplayPreferences) -> Self {
        let mut this = Self::new(topic.0.clone(), topic.1);
        this.display.set_preferences(*settings);
        this
    }

    fn reads(&self, topic: &Self::Topic) -> bool {
        self.topic == topic.0 && self.channels == topic.1
    }

    fn prepare(&mut self, settings: &MeterDisplayPreferences) {
        self.display.set_preferences(*settings);
    }

    /// Drain, step the display, and report whether the interface must
    /// wake: a new window, a raw reading change, a status transition, or a
    /// display layer that moved. A running stream keeps publishing silence
    /// windows whose readings never move a layer, so those never wake —
    /// notifying on each would repaint at the control-poll rate forever.
    /// (Clip-latch changes wake as well; the table's caller folds those
    /// in, observing only freshly published readings.)
    fn poll(&mut self, now: Instant) -> bool {
        let source_present = self.topic.publisher_present();
        let published = self.poll_windows(now, source_present);
        let visible = self.display.poll(now, source_present);
        published || visible
    }
}

impl MeterSubscription {
    /// Whether every layer of every channel is parked at the scale bottom:
    /// further frames would not move anything a viewer can see.
    fn at_rest(&self) -> bool {
        self.display.at_rest()
    }

    fn new(topic: LevelSource, channels: usize) -> Self {
        // The lease arms the demand (and later the engine subscription)
        // immediately; no mailbox round-trip is involved any more.
        let lease = topic.subscribe();
        Self {
            topic,
            lease: Some(lease),
            subscription_epoch: 0,
            // A fresh lease cannot replay an old window: the engine gates
            // retained values by activation generation, so anything from
            // before this lease's demand burst is filtered on the bus side.
            sequence_fence: 0,
            last_window: None,
            channels,
            display: MeterDisplay::new(STALE_AFTER),
        }
    }

    /// Reads the newest engine window through the lease — the engine topic
    /// supersedes, so windows published between two reads collapse into the
    /// newest — and folds it into the display exactly as the relay-era
    /// drain did. Reports whether a new publication was accepted or the
    /// raw reading moved (including a drop to none). The delivery
    /// bookkeeping itself — staleness, waiting — lives in
    /// [`MeterDisplay::poll`], which runs once per pump after this drain.
    fn poll_windows(&mut self, now: Instant, source_present: bool) -> bool {
        if !source_present {
            // The transition is itself the wake: an absent publisher is
            // news exactly once, whether or not a reading was stored (and
            // a persisted stall without readings — a Waiting meter whose
            // publisher vanished — must wake just the same).
            let dropped = self.display.raw_levels().is_some()
                || self.display.status() != MeterStatus::NoPublisher;
            self.display.drop_source();
            self.subscription_epoch = 0;
            self.sequence_fence = 0;
            self.last_window = None;
            return dropped;
        }
        // Split the borrows for the in-place read: the lease reads the
        // engine slot under its lock while the fold below mutates only the
        // display.
        let MeterSubscription {
            lease,
            subscription_epoch,
            sequence_fence,
            last_window,
            channels,
            display,
            ..
        } = self;
        let channels = *channels;
        let mut raw_changed = false;
        let accepted = lease.as_ref().and_then(|lease| {
            lease.read_latest(|epoch, window| {
                // A renewed engine subscription restarts sequence numbering:
                // fresh fences, exactly as the relay's re-subscription did.
                if epoch != *subscription_epoch {
                    *subscription_epoch = epoch;
                    *sequence_fence = 0;
                    *last_window = None;
                    display.reset_sequence_fence();
                }
                let meta = window.meta();
                let header = *window.header();
                let elements = window.elements();
                if !valid_level_window(
                    channels,
                    meta.sequence,
                    *sequence_fence,
                    header,
                    elements,
                    *last_window,
                ) {
                    return None;
                }
                let window_id = (header.timeline_epoch, header.frame_end);
                let fresh = *last_window != Some(window_id);
                *sequence_fence = meta.sequence;
                *last_window = Some(window_id);
                raw_changed |=
                    display.observe(meta.sequence, fresh, elements, window_secs(header), now);
                Some(())
            })
        });
        accepted.is_some() || raw_changed
    }
}

/// True window duration; validation guarantees positive frames and rate.
fn window_secs(header: AudioWindow) -> Duration {
    Duration::from_secs_f64((header.frame_end - header.frame_start) as f64 / header.sample_rate)
}

fn valid_level_window(
    channels: usize,
    sequence: u64,
    sequence_fence: u64,
    header: AudioWindow,
    levels: &[ChannelLevel],
    last_window: Option<(u64, u64)>,
) -> bool {
    sequence > sequence_fence
        && channels > 0
        && header.timeline_epoch != 0
        && header.frame_end > header.frame_start
        && header.sample_rate.is_finite()
        && header.sample_rate > 0.0
        && levels.len() == channels
        && levels.iter().all(|level| {
            level.peak.is_finite() && level.peak >= 0.0 && level.rms.is_finite() && level.rms >= 0.0
        })
        && last_window
            .is_none_or(|(epoch, end)| epoch != header.timeline_epoch || header.frame_start >= end)
}

#[cfg(test)]
mod tests;
