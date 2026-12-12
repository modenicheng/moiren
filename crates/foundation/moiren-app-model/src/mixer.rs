//! Persisted channel-strip state and its typed mode label. The preparation
//! side (strip configs, solo reachability) stays with the service runtime.

use moiren_engine::processor::StripConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MixerState {
    pub gain: f64,
    pub balance: f64,
    pub muted: bool,
    pub dimmed: bool,
    pub solo: bool,
    pub channel_mode: usize,
}

impl Default for MixerState {
    fn default() -> Self {
        Self {
            gain: 1.0,
            balance: 0.0,
            muted: false,
            dimmed: false,
            solo: false,
            channel_mode: 0,
        }
    }
}

/// The channel-mode button's label as a typed stable key (APP-9): the
/// service layer returns this instead of translating, and the paint site
/// (`ui/pages/mixer/strip_controls.rs`) looks the zh-CN catalog up, so a
/// locale switch re-renders instead of freezing service-side text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MixerModeLabel {
    /// Normal mode on a stereo channel.
    Stereo,
    /// Normal mode on any other width.
    Channels(usize),
    /// Mono average.
    Mono,
    /// Reverse channel order.
    Swap,
    /// Left channel to both outputs.
    Left,
    /// Right channel to both outputs.
    Right,
    /// One channel isolated (`1..=channels`).
    SoloChannel(usize),
}

impl MixerState {
    pub fn valid(self, channels: usize) -> bool {
        self.gain.is_finite()
            && (0.0..=16.0).contains(&self.gain)
            && self.balance.is_finite()
            && (-1.0..=1.0).contains(&self.balance)
            && self.channel_mode <= channels + 2
    }

    /// The channel-mode button's label as a stable key, translated at the
    /// paint site — never here (APP-9). The stored state is the
    /// `channel_mode` index, never this value, so switching languages
    /// re-renders rather than freezing text.
    pub fn mode_label(self, channels: usize) -> MixerModeLabel {
        match self.channel_mode {
            0 if channels == 2 => MixerModeLabel::Stereo,
            0 => MixerModeLabel::Channels(channels),
            1 => MixerModeLabel::Mono,
            mode if mode == channels + 2 => MixerModeLabel::Swap,
            2 if channels == 2 => MixerModeLabel::Left,
            3 if channels == 2 => MixerModeLabel::Right,
            mode => MixerModeLabel::SoloChannel(mode - 1),
        }
    }

    pub fn next_mode(mut self, channels: usize) -> Self {
        self.channel_mode = (self.channel_mode + 1) % (channels + 3);
        self
    }

    /// The prepared strip shape one mixer state lowers to. Lives beside the
    /// state so the document layer and the service prepare identical values.
    pub fn config(self, channels: usize, audible: bool) -> StripConfig {
        use moiren_engine::processor::ChannelMode;
        let mode = match self.channel_mode {
            0 => ChannelMode::Normal,
            1 => ChannelMode::Mono,
            mode if mode == channels + 2 => ChannelMode::Swap,
            mode => ChannelMode::Solo(mode - 2),
        };
        StripConfig {
            balance: self.balance,
            gain: self.gain
                * if self.dimmed {
                    10f64.powf(-12. / 20.)
                } else {
                    1.
                },
            muted: self.muted || !audible,
            mode,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_balance_round_trips_and_reaches_prepared_strip() {
        let state: MixerState = serde_json::from_value(serde_json::json!({
            "balance": 0.5,
            "gain": 0.25,
            "dimmed": true,
            "channel_mode": 3
        }))
        .unwrap();
        assert!(state.valid(2));
        assert_eq!(serde_json::to_value(state).unwrap()["balance"], 0.5);
        let config = state.config(2, true);
        assert_eq!(config.balance, 0.5);
        assert_eq!(config.mode, moiren_engine::processor::ChannelMode::Solo(1));
        assert!((config.gain - 0.25 * 10f64.powf(-12. / 20.)).abs() < 1e-12);
    }

    #[test]
    fn stereo_channel_modes_use_compact_labels_without_changing_indices() {
        let mut state = MixerState::default();
        for label in [
            MixerModeLabel::Stereo,
            MixerModeLabel::Mono,
            MixerModeLabel::Left,
            MixerModeLabel::Right,
            MixerModeLabel::Swap,
        ] {
            assert_eq!(state.mode_label(2), label);
            state = state.next_mode(2);
        }
        assert_eq!(state.channel_mode, 0);
    }

    #[test]
    fn channel_mode_cycles_each_channel_and_rejects_out_of_range() {
        for channels in [1, 2, 6] {
            let mut state = MixerState::default();
            let mut labels = std::collections::BTreeSet::new();
            for _ in 0..channels + 3 {
                assert!(state.valid(channels));
                assert!(labels.insert(state.mode_label(channels)));
                state = state.next_mode(channels);
            }
            assert_eq!(state.channel_mode, 0);
            state.channel_mode = channels + 3;
            assert!(!state.valid(channels));
        }
    }
}
