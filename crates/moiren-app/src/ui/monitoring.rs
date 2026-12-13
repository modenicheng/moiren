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
const SCALE_TICK_DB: f32 = -72.;

/// How far under the last tick a reading must fall before no layer can move
/// a visible pixel: the tail spans 3% of the track, and −24 dB under the tick
/// leaves every layer under a third of that tail's smallest gradation.
const REST_BELOW_TICK_DB: f32 = 24.;

/// A display parked at or under this reading is visually at the scale bottom;
/// the animation-frame loop can stand down until fresh data lifts a layer.
pub(super) const REST_DB: f32 = SCALE_TICK_DB - REST_BELOW_TICK_DB;

mod ballistics;
mod display;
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
pub use display::CLIP_RESET_HOLD;
pub(crate) use display::{ClipLatch, MeterDisplay};
pub(crate) use observation::ObservationSnapshot;
pub use reduction::{DetectorLevels, NodeReductions};
pub use spectrum::{NodeSpectra, OctaveGrid, SPECTRUM_NOMINAL_SPAN_HZ, SpectrumCurve};
#[cfg(test)]
use table::SUBSCRIPTION_GRACE;
use table::{SubscriptionTable, TopicSubscription};

/// Ballistics-processed presentation reading for one channel: the moving
/// peak-programme bar fill, the held recent-maximum marker, and the smoothed
/// RMS body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayLevel {
    pub bar: f32,
    pub marker: f32,
    pub rms: f32,
}

/// Why a meter or spectrum subscription sits in the error state. The payload
/// is diagnostic data (a topic-infrastructure Display string), never rendered
/// text: the sentence is chosen and translated at paint time by
/// [`MeterStatus::text`], so a locale switch re-renders instead of freezing
/// the wording captured when the fault happened (design 21 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterFault {
    /// The subscription request was refused before reaching the topic
    /// (mailbox busy, service exiting or disconnected).
    SubscribeFailed,
    /// Handing the subscriber over failed; the topic infrastructure's
    /// Display string (topic name, cause) is kept as diagnostic data.
    TakeFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterStatus {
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
    pub fn text(&self) -> String {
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
pub struct MeterSubscriptions {
    pub input: Option<[ChannelLevel; 2]>,
    pub output: Option<[ChannelLevel; 2]>,
    pub input_status: MeterStatus,
    pub output_status: MeterStatus,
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
    pub fn new() -> Self {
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

    pub fn set_preferences(&mut self, settings: MeterDisplayPreferences) {
        self.settings = settings;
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
    pub fn update(&mut self, snapshot: &AppSnapshot, visible: bool) -> bool {
        self.update_points(snapshot, visible, visible)
    }

    /// Source and output demand are independent: scrolling one observation
    /// point completely out of view releases only its own subscription.
    pub fn update_points(
        &mut self,
        snapshot: &AppSnapshot,
        input_visible: bool,
        output_visible: bool,
    ) -> bool {
        self.update_points_at(snapshot, input_visible, output_visible, Instant::now())
    }

    /// Ballistics-smoothed source reading for presentation; `None` exactly
    /// when the raw observation ([`Self::input`]) is unavailable.
    pub fn display_input(&self) -> Option<[DisplayLevel; 2]> {
        self.input_subscription
            .as_ref()
            .and_then(|subscription| stereo_display(subscription.display.levels()))
    }

    /// Whether every observed point is parked at the scale bottom, so the
    /// display stays current without animation frames. Unobserved points
    /// hold no subscription and cannot move anything.
    pub fn at_rest(&self) -> bool {
        [&self.input_subscription, &self.output_subscription]
            .into_iter()
            .all(|subscription| subscription.as_ref().is_none_or(MeterSubscription::at_rest))
    }

    /// Ballistics-smoothed output reading for presentation; `None` exactly
    /// when the raw observation ([`Self::output`]) is unavailable.
    pub fn display_output(&self) -> Option<[DisplayLevel; 2]> {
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
    pub fn new(handle: AppHandle) -> Self {
        Self {
            generation: None,
            settings: MeterDisplayPreferences::default(),
            table: SubscriptionTable::new(handle),
            clips: BTreeMap::new(),
        }
    }

    pub fn set_preferences(&mut self, settings: MeterDisplayPreferences) {
        self.settings = settings;
    }

    pub fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        self.update_at(snapshot, visible, Instant::now())
    }

    pub fn update_at(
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
        // refuses to re-latch for [`CLIP_RESET_HOLD`], so a stream that is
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
    pub fn at_rest(&self) -> bool {
        self.table.values().all(MeterSubscription::at_rest)
    }

    /// Ballistics-smoothed stereo projection for presentation.
    pub fn levels(&self, id: NodeId) -> Option<[DisplayLevel; 2]> {
        let levels: &[DisplayLevel; 2] = self.channel_levels(id)?.try_into().ok()?;
        Some(*levels)
    }

    /// Ballistics-smoothed per-channel readings for presentation.
    pub fn channel_levels(&self, id: NodeId) -> Option<&[DisplayLevel]> {
        self.table
            .get(id)
            .and_then(|subscription| subscription.display.levels())
    }

    pub fn raw_levels(&self, id: NodeId) -> Option<&[ChannelLevel]> {
        self.table
            .get(id)
            .and_then(|subscription| subscription.display.raw_levels())
    }

    pub fn status(&self, id: NodeId) -> MeterStatus {
        self.table
            .get(id)
            .map(|subscription| subscription.display.status())
            .unwrap_or(MeterStatus::Waiting)
    }

    pub fn clips(&self, id: NodeId) -> [bool; 2] {
        let clips = self.channel_clips(id);
        [
            clips.first().copied().unwrap_or(false),
            clips.get(1).copied().unwrap_or(false),
        ]
    }

    pub fn channel_clips(&self, id: NodeId) -> &[bool] {
        self.clips
            .get(&id)
            .map(ClipLatch::clips)
            .unwrap_or_default()
    }

    /// Clear one node's clip latches by hand. The clear is acknowledged
    /// before this returns, and the node refuses to re-latch for
    /// [`CLIP_RESET_HOLD`], so an ongoing overload cannot undo the click
    /// faster than the user can see it. Takes the reset's instant so tests
    /// can drive the hold; the click handler passes the live clock.
    pub fn reset_clip_at(&mut self, id: NodeId, now: Instant) {
        // The entry is materialized even for a node holding no latch yet:
        // the reset's hold is a fact about the node, independent of
        // whether a latch existed to clear.
        self.clips.entry(id).or_default().reset(now);
    }

    /// Whether `id`'s manual reset still holds its latch off at `now`.
    pub fn clip_reset_held(&self, id: NodeId, now: Instant) -> bool {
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
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_millis(4);

    #[test]
    fn meter_fault_text_translates_at_paint_per_locale() {
        // The stored fault is data, so the sentence is chosen at paint time:
        // pin both locale renderings explicitly, ending on the default
        // locale so the process-global state is left as the test found it.
        let subscribe_failed = MeterStatus::Error(MeterFault::SubscribeFailed);
        let take_failed = MeterStatus::Error(MeterFault::TakeFailed("topic closed".into()));
        rust_i18n::set_locale(crate::i18n::SIMPLIFIED_CHINESE);
        assert_eq!(subscribe_failed.text(), "电平表订阅失败");
        assert_eq!(take_failed.text(), "电平表订阅：topic closed");
        rust_i18n::set_locale(crate::i18n::ENGLISH);
        assert_eq!(subscribe_failed.text(), "Meter subscription failed");
        assert_eq!(take_failed.text(), "Meter subscription: topic closed");
    }

    #[test]
    fn ballistics_reach_rest_only_after_every_layer_decays_under_the_scale_bottom() {
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        assert!(channel.at_rest(), "fresh silence starts at rest");
        channel.ingest(ChannelLevel { peak: 1., rms: 0.5 }, WINDOW, start);
        channel.advance(start);
        assert!(!channel.at_rest(), "a loud window breaks rest");
        // Digital silence at the real publication cadence: windows keep
        // arriving every 4 ms, the bar falls at the default Fast 40 dB/s,
        // the marker holds 0 dBFS for the default half second, and the RMS
        // body glides down with its integrator.
        for tick in 1..=800u32 {
            let now = start + WINDOW * tick;
            channel.ingest(ChannelLevel { peak: 0., rms: 0. }, WINDOW, now);
            channel.advance(now);
            if matches!(tick * 4, 100 | 200 | 400 | 800) {
                assert!(!channel.at_rest(), "still decaying at {} ms", tick * 4);
            }
        }
        assert!(
            channel.at_rest(),
            "every layer parks at the scale bottom eventually"
        );
    }

    #[test]
    fn sub_visible_readings_keep_the_display_at_rest() {
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        channel.ingest(
            ChannelLevel {
                peak: 10f32.powf(REST_DB / 20.),
                rms: 0.,
            },
            WINDOW,
            start,
        );
        channel.advance(start);
        assert!(
            channel.at_rest(),
            "a reading already under the visible bottom cannot move a pixel"
        );
    }

    #[test]
    fn rest_threshold_tracks_the_shared_fader_scale_floor() {
        use crate::ui::widgets::fader::FaderScale;
        let &(tick, _) = FaderScale::ANCHORS.last().expect("non-empty");
        assert_eq!(
            tick as f32, SCALE_TICK_DB,
            "the rest threshold must follow the painted scale's last tick"
        );
        const {
            assert!(REST_DB < SCALE_TICK_DB);
        }
    }

    #[test]
    fn clip_latch_retains_each_channel_until_explicit_reset() {
        let now = Instant::now();
        let mut latch = ClipLatch::default();
        latch.observe_slice(&[1., 0.9][..], now);
        latch.observe_slice(&[0., 0.][..], now);
        assert_eq!(latch.clips(), &[true, false]);
        latch.observe_slice(&[0., 1.1][..], now);
        assert_eq!(latch.clips(), &[true, true]);
        latch = ClipLatch::default();
        assert!(latch.clips().is_empty());
    }

    #[test]
    fn clip_latch_observes_but_does_not_latch_while_a_manual_reset_holds() {
        let start = Instant::now();
        let mut latch = ClipLatch::default();
        // The manual reset starts the hold: overloads are observed but the
        // latch stays off while it lasts.
        latch.reset(start);
        // A fresh latch widens to the first window's channel count, which is
        // reported as a layout change, but nothing lights.
        assert!(latch.observe_slice(&[1.2, 1.2][..], start));
        assert_eq!(latch.clips(), &[false, false], "a held latch stays dark");
        // The hold expiring is what lets the same still-overloading window
        // latch again: the latch itself remembers nothing about the hold.
        assert!(latch.observe_slice(&[1.2, 1.2][..], start + CLIP_RESET_HOLD));
        assert_eq!(latch.clips(), &[true, true]);
    }

    /// The manual reset's hold is time, not a latch: inside
    /// [`CLIP_RESET_HOLD`] a still-overloading window leaves the lamp out,
    /// and the first overloading window after it latches again — so the
    /// click visibly works while a signal that keeps clipping still warns.
    /// Driven through `NodeMeters` with an injected clock, as `update_at`
    /// already takes one.
    #[test]
    fn manual_clip_reset_holds_until_the_window_expires_then_latches_again() {
        use crate::service::{
            AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
            test_backend::FakeBackend,
        };
        use std::sync::atomic::Ordering;

        let backend = FakeBackend::default();
        backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
        let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
            Ok(Box::new(backend.clone()))
        }))
        .unwrap();
        let handle = runtime.handle();
        handle
            .try_request(AppRequest::Start(SessionSpec {
                source: InputSelection::Physical {
                    endpoint_id: "input".into(),
                },
                output_endpoint_id: "output".into(),
                gain: 1.,
                pan: 0.,
                max_block_frames: 256,
            }))
            .unwrap();
        let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
            handle
                .try_snapshot()
                .filter(|snapshot| snapshot.phase == SessionPhase::Running)
        });
        let node = snapshot.graph.graph.nodes()[0].id();
        let mut meters = NodeMeters::new(handle.clone());
        // The subscription is built on its first pass; after that every pass
        // drains a fresh full-scale window (the fake backend keeps rendering
        // 96-frame blocks), so each `update_at` below observes an overload.
        crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
            let now = Instant::now();
            meters.update_at(&snapshot, [node], now);
            std::thread::sleep(Duration::from_millis(5));
            meters.clips(node) == [true, true]
        });
        let reset = Instant::now();
        meters.reset_clip_at(node, reset);
        assert_eq!(meters.clips(node), [false, false]);

        // Inside the hold, freshly published overloading windows arrive and
        // the latch stays out.
        for step in 1..=4u32 {
            let now = reset + Duration::from_millis(20) * step;
            crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
                let mut published = false;
                while !published {
                    meters.update_at(&snapshot, [node], Instant::now());
                    published = meters
                        .raw_levels(node)
                        .is_some_and(|levels| levels.iter().all(|level| level.peak >= 1.));
                    if !published {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                true
            });
            assert!(
                now.saturating_duration_since(reset) < CLIP_RESET_HOLD,
                "the injected clock must stay inside the hold"
            );
            assert_eq!(
                meters.clips(node),
                [false, false],
                "a held latch must survive published overload windows at {:?}",
                now.saturating_duration_since(reset)
            );
        }
        assert!(
            meters.clip_reset_held(node, reset + Duration::from_millis(299)),
            "the hold covers the whole three tenths"
        );
        assert!(
            !meters.clip_reset_held(node, reset + CLIP_RESET_HOLD),
            "the hold ends after three tenths of a second"
        );

        // Past the hold, a new overloading window latches again.
        crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
            std::thread::sleep(Duration::from_millis(5));
            meters.update_at(&snapshot, [node], reset + CLIP_RESET_HOLD);
            std::thread::sleep(Duration::from_millis(5));
            meters.update_at(&snapshot, [node], reset + CLIP_RESET_HOLD);
            meters.clips(node) == [true, true]
        });
        assert_eq!(
            meters.clips(node),
            [true, true],
            "a continuing overload latches again once the hold expires"
        );
        crate::ui::shell::test_harness::finish_service(runtime);
    }

    /// A clip latch belongs to the node, not to its meter subscription:
    /// dropping the subscription (an empty visible set pushed past the
    /// shared grace window) must leave a lit latch lit, because the lamp's
    /// truth outlives the meter that fed it.
    #[test]
    fn clip_latch_survives_a_dropped_subscription() {
        use crate::service::{
            AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
            test_backend::FakeBackend,
        };
        use std::sync::atomic::Ordering;

        let backend = FakeBackend::default();
        backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
        let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
            Ok(Box::new(backend.clone()))
        }))
        .unwrap();
        let handle = runtime.handle();
        handle
            .try_request(AppRequest::Start(SessionSpec {
                source: InputSelection::Physical {
                    endpoint_id: "input".into(),
                },
                output_endpoint_id: "output".into(),
                gain: 1.,
                pan: 0.,
                max_block_frames: 256,
            }))
            .unwrap();
        let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
            handle
                .try_snapshot()
                .filter(|snapshot| snapshot.phase == SessionPhase::Running)
        });
        let node = snapshot.graph.graph.nodes()[0].id();
        let mut meters = NodeMeters::new(handle.clone());
        // The subscription is built on its first pass; after that every pass
        // drains a fresh full-scale window (the fake backend keeps rendering
        // 96-frame blocks), so each `update_at` below observes an overload.
        crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
            let now = Instant::now();
            meters.update_at(&snapshot, [node], now);
            std::thread::sleep(Duration::from_millis(5));
            meters.clips(node) == [true, true]
        });
        assert!(
            meters.levels(node).is_some(),
            "the fixture must hold a live, reading subscription"
        );
        // An empty visible set pushed past SUBSCRIPTION_GRACE drops the
        // node's subscription…
        meters.update_at(
            &snapshot,
            [],
            Instant::now() + SUBSCRIPTION_GRACE + Duration::from_millis(50),
        );
        assert!(
            meters.levels(node).is_none(),
            "the subscription must be dropped past the grace window"
        );
        // …while the node's clip latch survives it.
        assert_eq!(
            meters.clips(node),
            [true, true],
            "the latch must outlive the dropped subscription"
        );
        crate::ui::shell::test_harness::finish_service(runtime);
    }

    /// The display owns a sequence fence of its own: a window whose
    /// sequence does not advance past the last accepted one is a replay,
    /// not fresh audio, and must leave the stored reading untouched.
    #[test]
    fn display_rejects_a_replayed_sequence() {
        let start = Instant::now();
        let mut display = MeterDisplay::new(STALE_AFTER);
        let levels = [ChannelLevel {
            peak: 0.5,
            rms: 0.3,
        }; 2];
        assert!(display.observe(1, true, &levels, WINDOW, start));
        let accepted = display
            .raw_levels()
            .expect("the first window is stored")
            .to_vec();
        assert!(
            !display.observe(1, true, &levels, WINDOW, start + WINDOW),
            "a replayed sequence must be refused"
        );
        assert_eq!(
            display.raw_levels(),
            Some(accepted.as_slice()),
            "the refused window must not touch the stored reading"
        );
    }

    /// Dropping the source clears the sequence fence with the readings, so
    /// a re-subscribed topic that restarts its numbering at low sequences
    /// is accepted again instead of being fenced out forever.
    #[test]
    fn drop_source_resets_the_fence() {
        let start = Instant::now();
        let mut display = MeterDisplay::new(STALE_AFTER);
        let levels = [ChannelLevel {
            peak: 0.5,
            rms: 0.3,
        }; 2];
        assert!(display.observe(5, true, &levels, WINDOW, start));
        display.drop_source();
        assert_eq!(display.status(), MeterStatus::NoPublisher);
        assert_eq!(display.raw_levels(), None);
        assert_eq!(display.levels(), None);
        assert!(
            display.observe(1, true, &levels, WINDOW, start + WINDOW),
            "a restarted numbering below the old fence must be accepted"
        );
    }

    /// The clip judges one window's own peak, and a re-read of that same
    /// window keeps what it reported. A peak from an earlier window must
    /// never linger: carried over, it latched the lamp again long after the
    /// signal had settled below 0 dBFS.
    #[test]
    fn clip_latch_judges_the_reread_window_and_keeps_its_latch() {
        let now = Instant::now();
        let mut latch = ClipLatch::default();
        // A full-scale window latches.
        assert!(latch.observe_slice(&[1.4][..], now));
        assert_eq!(latch.clips(), &[true]);
        // Re-reading that same window again keeps the latch (nothing to do).
        assert!(!latch.observe_slice(&[1.4][..], now));
        assert_eq!(latch.clips(), &[true]);
    }

    /// After a manual reset, a settled window must leave the lamp out at any
    /// point past the hold: what latches afterwards is the current reading,
    /// which for a settled signal is below full scale. A carried-over peak
    /// from before the reset is exactly what used to relight it.
    #[test]
    fn a_settled_window_after_a_clip_latch_reset_keeps_the_lamp_out() {
        let start = Instant::now();
        let mut latch = ClipLatch::default();
        latch.observe_slice(&[1.4][..], start);
        assert_eq!(latch.clips(), &[true]);
        // The press clears the latch; the hold keeps it clear.
        latch.reset(start);
        let settled = [0.25_f32];
        // Every observe below sits past the hold, so what keeps the lamp
        // out is the settled reading itself, not the hold.
        for step in 1..=100 {
            let now = start + CLIP_RESET_HOLD + WINDOW * step;
            latch.observe_slice(&settled[..], now);
        }
        assert_eq!(latch.clips(), &[false]);
        // A genuine overload latches again.
        assert!(latch.observe_slice(&[1.01][..], start + CLIP_RESET_HOLD + WINDOW * 101));
        assert_eq!(latch.clips(), &[true]);
    }

    #[test]
    fn clip_latch_retains_overloads_beyond_the_stereo_pair() {
        let now = Instant::now();
        let mut latch = ClipLatch::default();
        let mut peaks = [0f32; 6];
        peaks[5] = 1.2;
        latch.observe_slice(&peaks[..], now);
        peaks[5] = 0.;
        latch.observe_slice(&peaks[..], now);
        assert_eq!(latch.clips(), &[false, false, false, false, false, true]);
    }

    #[test]
    fn node_level_windows_accept_the_graph_channel_width() {
        let header = AudioWindow {
            timeline_epoch: 7,
            frame_start: 128,
            frame_end: 256,
            sample_rate: 48_000.0,
        };
        let mono = [ChannelLevel {
            peak: 0.5,
            rms: 0.25,
        }];
        let surround = [ChannelLevel {
            peak: 0.5,
            rms: 0.25,
        }; 6];

        assert!(valid_level_window(1, 2, 1, header, &mono, None));
        assert!(valid_level_window(6, 2, 1, header, &surround, None));
        assert!(!valid_level_window(2, 2, 1, header, &mono, None));
        assert!(!valid_level_window(6, 2, 1, header, &surround[..2], None));
    }

    #[test]
    fn node_meter_stereo_projection_requires_exactly_two_channels() {
        let levels = [ChannelLevel {
            peak: 0.5,
            rms: 0.25,
        }; 2];
        let projected: &[ChannelLevel; 2] = levels.as_slice().try_into().unwrap();
        assert_eq!(*projected, levels);
        assert!(<[ChannelLevel; 2]>::try_from(&levels[..1]).is_err());
        assert!(<[ChannelLevel; 2]>::try_from(&levels[..]).is_ok());
    }

    #[test]
    fn falling_peak_never_undershoots_the_current_received_target() {
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        channel.ingest(ChannelLevel { peak: 1., rms: 0. }, WINDOW, start);
        channel.advance(start);
        channel.ingest(
            ChannelLevel { peak: 0.1, rms: 0. },
            WINDOW,
            start + Duration::from_secs(10),
        );
        channel.advance(start + Duration::from_secs(10));
        assert!(channel.level().bar >= 0.1);
        assert!(channel.level().marker >= channel.level().bar);
    }

    #[test]
    fn ballistics_snap_the_peak_to_the_first_window_and_integrate_rms() {
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        channel.ingest(
            ChannelLevel {
                peak: 0.5,
                rms: 0.3,
            },
            WINDOW,
            start,
        );
        channel.advance(start);
        let level = channel.level();
        assert!((level.bar - 0.5).abs() < 0.000001, "the peak snaps");
        assert!((level.marker - 0.5).abs() < 0.000001, "the marker snaps");

        // The body integrates from silence, so one integration constant of a
        // constant 0.4 RMS reading moves it toward the target without
        // overshooting it.
        channel.ingest(
            ChannelLevel {
                peak: 0.5,
                rms: 0.4,
            },
            RMS_INTEGRATION,
            start + WINDOW,
        );
        channel.advance(start + WINDOW + RMS_INTEGRATION);
        let risen = channel.level().rms;
        assert!(
            risen > level.rms && risen < 0.4,
            "body {risen} rises toward the raw window without reaching it"
        );
    }

    #[test]
    fn ballistics_marker_holds_then_falls_at_the_preference_rate() {
        let start = Instant::now();
        let rate = crate::project::MeterFalloff::Fast.db_per_second();
        let mut channel = ChannelBallistics::new();
        channel.ingest(ChannelLevel { peak: 0.5, rms: 0. }, WINDOW, start);
        channel.advance(start);
        // Quieter windows never lower the marker while the hold lasts.
        channel.ingest(
            ChannelLevel { peak: 0.1, rms: 0. },
            WINDOW,
            start + Duration::from_millis(100),
        );
        channel.advance(start + Duration::from_millis(100));
        channel.ingest(
            ChannelLevel { peak: 0.1, rms: 0. },
            WINDOW,
            start + PEAK_HOLD,
        );
        channel.advance(start + PEAK_HOLD);
        assert!((channel.level().marker - 0.5).abs() < 0.000001);

        // 100 ms into the fall: −6.02 dB less the fall at the preference rate.
        channel.ingest(
            ChannelLevel { peak: 0., rms: 0. },
            WINDOW,
            start + PEAK_HOLD + Duration::from_millis(100),
        );
        channel.advance(start + PEAK_HOLD + Duration::from_millis(100));
        let db = 20. * channel.level().marker.max(f32::MIN_POSITIVE).log10();
        assert!((db - (-6.0206 - rate * 0.1)).abs() < 0.01);

        // A later, louder window raises the marker instantly and re-holds.
        channel.ingest(
            ChannelLevel { peak: 0.8, rms: 0. },
            WINDOW,
            start + PEAK_HOLD + Duration::from_millis(200),
        );
        channel.advance(start + PEAK_HOLD + Duration::from_millis(200));
        assert!((channel.level().marker - 0.8).abs() < 0.000001);
    }

    #[test]
    fn ballistics_peak_bar_moves_immediately_without_hold() {
        let start = Instant::now();
        let rate = crate::project::MeterFalloff::Fast.db_per_second();
        let mut channel = ChannelBallistics::new();
        channel.ingest(ChannelLevel { peak: 0.5, rms: 0. }, WINDOW, start);
        channel.advance(start);
        // A quieter window starts the fallback at once — the bar never pins
        // at the recent maximum the way the marker does.
        channel.ingest(
            ChannelLevel { peak: 0.1, rms: 0. },
            WINDOW,
            start + Duration::from_millis(100),
        );
        channel.advance(start + Duration::from_millis(100));
        let level = channel.level();
        assert!((level.marker - 0.5).abs() < 0.000001, "marker still holds");
        // 100 ms of fall below −6.02 dB, floored by the quieter target.
        let db = 20. * level.bar.max(f32::MIN_POSITIVE).log10();
        let expected = (-6.0206 - rate * 0.1).max(20. * 0.1f32.log10());
        assert!((db - expected).abs() < 0.01, "bar fell to {db} dB");

        // A louder window raises the bar instantly.
        channel.ingest(
            ChannelLevel { peak: 0.8, rms: 0. },
            WINDOW,
            start + Duration::from_millis(200),
        );
        channel.advance(start + Duration::from_millis(200));
        assert!((channel.level().bar - 0.8).abs() < 0.000001);
    }

    #[test]
    fn rms_body_glides_through_sustained_silence_instead_of_dropping_to_zero() {
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        for _ in 0..1_500 {
            channel.ingest(ChannelLevel { peak: 0., rms: 0.5 }, WINDOW, start);
        }
        channel.advance(start);
        let settled_db = 20. * channel.level().rms.max(f32::MIN_POSITIVE).log10();
        // One real second of digital silence keeps publishing windows; the
        // integrator decays exponentially (~29 dB per second at 150 ms) and
        // the display follows it downward instead of stepping to zero.
        for step in 0..250 {
            channel.ingest(
                ChannelLevel { peak: 0., rms: 0. },
                WINDOW,
                start + Duration::from_millis(step * 4),
            );
        }
        channel.advance(start + Duration::from_secs(1));
        let display_db = 20. * channel.level().rms.max(f32::MIN_POSITIVE).log10();
        assert!(
            display_db < settled_db - 20.,
            "body {display_db} dB did not glide down from {settled_db} dB"
        );
        assert!(
            display_db > settled_db - 60.,
            "body {display_db} dB snapped to silence from {settled_db} dB"
        );
    }

    #[test]
    fn rms_integration_flattens_window_envelope_ripple() {
        // A short RMS window swings with the bass envelope; feed that swing
        // (±6 dB at 5 Hz) and require the integrated body to keep the
        // displayed swing to a fraction of the input swing.
        let start = Instant::now();
        let mut channel = ChannelBallistics::new();
        let mut high: f32 = 0.;
        let mut low: f32 = 1.;
        for step in 0..40 {
            let rms = if step % 2 == 0 { 1. } else { 0.25 };
            channel.ingest(
                ChannelLevel { peak: 0., rms },
                Duration::from_millis(100),
                start + Duration::from_millis(100 * (step + 1)),
            );
            channel.advance(start + Duration::from_millis(100 * (step + 1)));
            // Skip the settling transient.
            if step >= 20 {
                high = high.max(channel.level().rms);
                low = low.min(channel.level().rms);
            }
        }
        let swing_db = 20. * (high / low).log10();
        assert!(
            swing_db < 3.,
            "displayed swing {swing_db} dB is not smoothed against the 12 dB input swing"
        );
    }

    /// The legacy source/output probe must follow the NodeMeters wake policy:
    /// a running stream publishes windows at its own cadence whether or not
    /// the readings move, so only a reading or status change may wake the
    /// interface (SD-8). Driven by the fake engine's constant source, whose
    /// windows stand in for silence: arriving, valid, and bit-identical.
    #[test]
    fn legacy_meter_wakes_on_changes_only_not_on_publications() {
        use std::sync::atomic::Ordering;

        use crate::service::{
            AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase,
            SessionSpec, test_backend::FakeBackend,
        };
        use crate::ui::{finish_service, wait_for, wait_until};

        let backend = FakeBackend::default();
        backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
        let backend_state = backend.0.clone();
        let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
            Ok(Box::new(backend.clone()))
        }))
        .unwrap();
        let handle = runtime.handle();
        handle
            .try_request(AppRequest::Start(SessionSpec {
                source: InputSelection::Physical {
                    endpoint_id: "input".into(),
                },
                output_endpoint_id: "output".into(),
                gain: 1.,
                pan: 0.,
                max_block_frames: 256,
            }))
            .unwrap();
        let snapshot = wait_for(Duration::from_secs(3), || {
            handle
                .try_snapshot()
                .filter(|snapshot| snapshot.phase == SessionPhase::Running)
        });

        let mut meters = MeterSubscriptions::new();
        // Fresh demand must wake once the first windows land (Waiting → Live,
        // no reading → first window): the new-subscription path stays loud.
        wait_until(Duration::from_secs(3), || {
            meters.update_points(&snapshot, true, true)
        });
        // Let the relayed readings converge on the constant source, then
        // require the stream to fall asleep: windows keep arriving, the
        // readings never move, so no poll may return true again.
        std::thread::sleep(Duration::from_secs(1));
        wait_until(Duration::from_secs(3), || {
            !meters.update_points(&snapshot, true, true)
                && !meters.update_points(&snapshot, true, true)
        });
        assert!(
            !meters.update_points(&snapshot, true, true),
            "a publication whose readings did not change must not wake"
        );

        // A raw reading change must wake even though the stream keeps
        // publishing: silencing the sink's feed drops its tap from full
        // scale to zero.
        let graph = &snapshot.graph.graph;
        let sink = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Sink)
            .expect("the template graph carries a sink");
        let feed = graph
            .edges()
            .iter()
            .find(|edge| {
                sink.inputs()
                    .iter()
                    .any(|port| port.id() == edge.dst_port())
            })
            .expect("the template graph wires the sink");
        handle
            .try_request(AppRequest::EditGraph(GraphEdit::Disconnect(feed.id())))
            .unwrap();
        wait_until(Duration::from_secs(3), || {
            handle.try_snapshot().is_some_and(|snapshot| {
                !snapshot
                    .graph
                    .graph
                    .edges()
                    .iter()
                    .any(|edge| edge.id() == feed.id())
            })
        });
        wait_until(Duration::from_secs(3), || {
            meters.update_points(&snapshot, true, true)
        });

        // A delivery stall is a status change: it must wake exactly once,
        // then stay quiet while the stall persists.
        backend_state.pause_audio.store(true, Ordering::Relaxed);
        // The stall clock starts at the feed's last delivery, not at this
        // store: on a loaded runner a publication can still land just after
        // the pause, so a fixed sleep underestimates the wait. Bound it.
        wait_until(STALE_AFTER + Duration::from_secs(3), || {
            meters.update_points(&snapshot, true, true)
        });
        assert!(
            !meters.update_points(&snapshot, true, true),
            "a persisted stall without new publications must not keep waking"
        );

        // Recovery is a status change too: Stale → Live with fresh readings.
        backend_state.pause_audio.store(false, Ordering::Relaxed);
        wait_until(Duration::from_secs(3), || {
            meters.update_points(&snapshot, true, true)
        });

        finish_service(runtime);
    }
}
