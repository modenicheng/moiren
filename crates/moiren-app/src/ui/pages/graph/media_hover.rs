//! The media row's handle-slot crossfade: the drag grip and the playing
//! bars share one icon position, and a hover change swaps them over
//! [`HANDLE_FADE`] instead of snapping. Pure logic — no window, no paint —
//! so the easing and the settle rule carry their own assertions.

use std::time::{Duration, Instant};

/// How long the grip takes to fade in or out.
pub(in crate::ui) const HANDLE_FADE: Duration = Duration::from_millis(140);

/// One in-flight crossfade of a media row's handle slot between the drag
/// grip and the beat bars. `None` anywhere it is stored means "at rest".
#[derive(Debug, Clone, Copy)]
pub(in crate::ui) struct HandleFade {
    /// The grip's share (0..1) when this fade began.
    from: f32,
    /// The grip's share at rest: 1 while a row is hovered, else 0.
    target: f32,
    at: Instant,
}

impl HandleFade {
    /// A fade toward `hovered`'s resting share, starting from where
    /// `previous` stands at `now` (a fade interrupted mid-way reverses from
    /// its current value, it does not jump). A fade out of rest starts from
    /// the opposite resting share: the caller only records a fade when the
    /// on-a-row state changed, so a rest without a fade means the grip
    /// showed exactly when `hovered` says it did not.
    pub(in crate::ui) fn begin(previous: Option<Self>, hovered: bool, now: Instant) -> Self {
        let from = match previous {
            Some(fade) => share(fade, now),
            None if hovered => 0.,
            None => 1.,
        };
        Self {
            from,
            target: if hovered { 1. } else { 0. },
            at: now,
        }
    }

    /// Whether the fade reached its target at `now`.
    pub(in crate::ui) fn settled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) >= HANDLE_FADE
    }
}

/// The grip's share of the handle slot right now: the animated value while
/// a fade runs, else the resting share (`1.0` when `hovered`, `0.0` not).
pub(in crate::ui::pages::graph) fn handle_mix(
    fade: Option<HandleFade>,
    hovered: bool,
    now: Instant,
) -> f32 {
    match fade {
        Some(fade) if !fade.settled(now) => share(fade, now),
        _ => {
            if hovered {
                1.
            } else {
                0.
            }
        }
    }
}

/// The fade's grip share at `now`: the eased run from `from` toward
/// `target`, clamped, so a late read rests exactly on the target.
fn share(fade: HandleFade, now: Instant) -> f32 {
    let progress = (now.saturating_duration_since(fade.at).as_secs_f32()
        / HANDLE_FADE.as_secs_f32())
    .clamp(0., 1.);
    let mix = fade.from + (fade.target - fade.from) * ease_out(progress);
    mix.clamp(0., 1.)
}

/// The fade's easing curve: a smoothstep, symmetric and monotone over the
/// whole 0..=1 span.
fn ease_out(progress: f32) -> f32 {
    progress * progress * (3. - 2. * progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grip_rests_full_only_while_a_row_is_hovered() {
        let now = Instant::now();
        assert_eq!(handle_mix(None, true, now), 1.0);
        assert_eq!(handle_mix(None, false, now), 0.0);
    }

    #[test]
    fn a_fade_in_rises_monotonically_and_settles_at_full() {
        let start = Instant::now();
        let fade = HandleFade::begin(None, true, start);
        assert_eq!(
            handle_mix(Some(fade), true, start),
            0.0,
            "a fade out of rest starts at the opposite resting share"
        );
        let mut previous = 0.;
        for step in 1..=28 {
            let now = start + Duration::from_millis(5 * step);
            let mix = handle_mix(Some(fade), true, now);
            assert!(mix > previous, "the fade-in must rise monotonically");
            previous = mix;
        }
        assert_eq!(handle_mix(Some(fade), true, start + HANDLE_FADE), 1.0);
    }

    #[test]
    fn a_fade_out_falls_monotonically_and_settles_at_rest() {
        let start = Instant::now();
        let fade = HandleFade::begin(None, false, start);
        assert_eq!(handle_mix(Some(fade), false, start), 1.0);
        let mut previous = 1.;
        for step in 1..=28 {
            let now = start + Duration::from_millis(5 * step);
            let mix = handle_mix(Some(fade), false, now);
            assert!(mix < previous, "the fade-out must fall monotonically");
            previous = mix;
        }
        assert_eq!(handle_mix(Some(fade), false, start + HANDLE_FADE), 0.0);
    }

    #[test]
    fn a_fade_reversed_midway_continues_from_its_current_share() {
        let start = Instant::now();
        let fade_in = HandleFade::begin(None, true, start);
        let mid = start + HANDLE_FADE / 2;
        let half = handle_mix(Some(fade_in), true, mid);
        assert!(
            half > 0.25 && half < 0.75,
            "midway the share sits strictly between the ends"
        );
        let reversed = HandleFade::begin(Some(fade_in), false, mid);
        assert!(
            (handle_mix(Some(reversed), false, mid) - half).abs() < 1e-4,
            "reversing a running fade must not jump"
        );
        let later = handle_mix(Some(reversed), false, mid + HANDLE_FADE / 4);
        assert!(later < half, "the reversed fade keeps falling");
        assert_eq!(handle_mix(Some(reversed), false, mid + HANDLE_FADE), 0.0);
    }

    #[test]
    fn settled_draws_the_line_at_the_full_fade_duration() {
        let start = Instant::now();
        let fade = HandleFade::begin(None, true, start);
        assert!(!fade.settled(start));
        assert!(!fade.settled(start + HANDLE_FADE - Duration::from_millis(1)));
        assert!(fade.settled(start + HANDLE_FADE));
    }
}
