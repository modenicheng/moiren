//! The media row's handle-slot crossfade: the drag grip and the playing
//! bars share one icon position, and a hover change swaps them over
//! [`HANDLE_FADE`] instead of snapping. A fade names the slot it animates,
//! so a grip keeps its exit animation after the pointer left its row.
//! Pure logic — no window, no paint — so the easing and the settle rule
//! carry their own assertions.

use std::time::{Duration, Instant};

/// How long the grip takes to fade in or out.
pub(in crate::ui) const HANDLE_FADE: Duration = Duration::from_millis(140);

/// The row whose handle slot is animating: its card and the row index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct HandleSlot {
    pub(in crate::ui) node: moiren_core::graph::NodeId,
    pub(in crate::ui) row: usize,
}

/// One in-flight crossfade of a media row's handle slot between the drag
/// grip and the beat bars. `None` anywhere it is stored means "at rest".
#[derive(Debug, Clone, Copy)]
pub(in crate::ui) struct HandleFade {
    /// The slot whose grip this fade animates.
    slot: HandleSlot,
    /// The grip's share (0..1) when this fade began.
    from: f32,
    /// The grip's share at rest: 1 while a row is hovered, else 0.
    target: f32,
    at: Instant,
}

impl HandleFade {
    /// A fade of `slot`'s grip toward `hovered` — the slot's state *after*
    /// the change. It starts from where a fade already running on that very
    /// slot stands, else from the opposite resting share (0 entering, 1
    /// leaving). A fade that was running on another slot is simply replaced.
    pub(in crate::ui) fn begin(
        previous: Option<Self>,
        slot: HandleSlot,
        hovered: bool,
        now: Instant,
    ) -> Self {
        let from = match previous {
            // Continue where a fade on this very slot stands: interrupted
            // mid-way it reverses from its current value, it does not jump.
            Some(fade) if fade.slot == slot => share(fade, now),
            // A fade for another slot is simply replaced, and a fade out of
            // rest starts from the opposite resting share: 0 entering, 1
            // leaving.
            _ => {
                if hovered {
                    0.
                } else {
                    1.
                }
            }
        };
        Self {
            slot,
            from,
            target: if hovered { 1. } else { 0. },
            at: now,
        }
    }

    /// The slot whose grip is fading.
    pub(in crate::ui) fn slot(&self) -> HandleSlot {
        self.slot
    }

    /// Whether the fade reached its target at `now`.
    pub(in crate::ui) fn settled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) >= HANDLE_FADE
    }
}

/// The grip's share for `slot` right now: the animated value while a fade
/// runs on that very slot, else the resting share — `1.0` when `slot` is
/// the hovered row, `0.0` when it is not (or `slot` is `None`). A stored
/// fade names the hovered row (its target is that row's state after the
/// change), so a fade for another slot never lifts this one; with no fade
/// stored the query itself names the hovered row.
pub(in crate::ui::pages::graph) fn handle_mix(
    fade: Option<HandleFade>,
    slot: Option<HandleSlot>,
    now: Instant,
) -> f32 {
    match fade {
        Some(fade) if !fade.settled(now) && Some(fade.slot()) == slot => share(fade, now),
        _ => {
            let hovered = match fade {
                Some(fade) => (fade.target == 1.).then_some(fade.slot()),
                None => slot,
            };
            if slot.is_some() && slot == hovered {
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
    use moiren_core::graph::{LogicalGraph, NodeKind};

    /// Two slots on two distinct cards: a fresh graph mints the node ids.
    fn slots() -> (HandleSlot, HandleSlot) {
        let mut graph = LogicalGraph::new();
        let mut node = || {
            graph
                .create_node(NodeKind::MediaPlaylist, 2)
                .expect("a fresh graph accepts a media node")
        };
        let a = HandleSlot {
            node: node(),
            row: 2,
        };
        let b = HandleSlot {
            node: node(),
            row: 0,
        };
        (a, b)
    }

    #[test]
    fn the_grip_rests_full_only_while_a_row_is_hovered() {
        let (slot, _) = slots();
        let now = Instant::now();
        assert_eq!(handle_mix(None, Some(slot), now), 1.0);
        assert_eq!(handle_mix(None, None, now), 0.0);
    }

    #[test]
    fn a_fade_in_rises_monotonically_and_settles_at_full() {
        let (slot, _) = slots();
        let start = Instant::now();
        let fade = HandleFade::begin(None, slot, true, start);
        assert_eq!(
            handle_mix(Some(fade), Some(slot), start),
            0.0,
            "a fade out of rest starts at the opposite resting share"
        );
        let mut previous = 0.;
        for step in 1..=28 {
            let now = start + Duration::from_millis(5 * step);
            let mix = handle_mix(Some(fade), Some(slot), now);
            assert!(mix > previous, "the fade-in must rise monotonically");
            previous = mix;
        }
        assert_eq!(handle_mix(Some(fade), Some(slot), start + HANDLE_FADE), 1.0);
    }

    /// Leaving a row at rest births the fade-out at full: it falls
    /// monotonically and settles at the empty rest.
    #[test]
    fn a_fade_out_falls_monotonically_and_settles_at_rest() {
        let (slot, _) = slots();
        let start = Instant::now();
        let fade = HandleFade::begin(None, slot, false, start);
        assert_eq!(handle_mix(Some(fade), Some(slot), start), 1.0);
        let mut previous = 1.;
        for step in 1..=28 {
            let now = start + Duration::from_millis(5 * step);
            let mix = handle_mix(Some(fade), Some(slot), now);
            assert!(mix < previous, "the fade-out must fall monotonically");
            previous = mix;
        }
        assert_eq!(handle_mix(Some(fade), Some(slot), start + HANDLE_FADE), 0.0);
    }

    #[test]
    fn a_fade_reversed_midway_continues_from_its_current_share() {
        let (slot, _) = slots();
        let start = Instant::now();
        let fade_in = HandleFade::begin(None, slot, true, start);
        let mid = start + HANDLE_FADE / 2;
        let half = handle_mix(Some(fade_in), Some(slot), mid);
        assert!(
            half > 0.25 && half < 0.75,
            "midway the share sits strictly between the ends"
        );
        let reversed = HandleFade::begin(Some(fade_in), slot, false, mid);
        assert!(
            (handle_mix(Some(reversed), Some(slot), mid) - half).abs() < 1e-4,
            "reversing a running fade must not jump"
        );
        let later = handle_mix(Some(reversed), Some(slot), mid + HANDLE_FADE / 4);
        assert!(later < half, "the reversed fade keeps falling");
        assert_eq!(
            handle_mix(Some(reversed), Some(slot), mid + HANDLE_FADE),
            0.0
        );
    }

    #[test]
    fn settled_draws_the_line_at_the_full_fade_duration() {
        let (slot, _) = slots();
        let start = Instant::now();
        let fade = HandleFade::begin(None, slot, true, start);
        assert!(!fade.settled(start));
        assert!(!fade.settled(start + HANDLE_FADE - Duration::from_millis(1)));
        assert!(fade.settled(start + HANDLE_FADE));
    }

    /// A fade belongs to its slot: another slot reads its own resting
    /// share — empty, since nothing asks for it — whether the foreign fade
    /// is running or has settled.
    #[test]
    fn a_fade_for_one_slot_leaves_another_slot_at_its_resting_share() {
        let (a, b) = slots();
        let start = Instant::now();
        let fade = HandleFade::begin(None, a, true, start);
        let midway = start + HANDLE_FADE / 2;
        assert_eq!(
            handle_mix(Some(fade), Some(b), midway),
            0.0,
            "another slot's running fade must not lift this slot"
        );
        assert_eq!(handle_mix(Some(fade), None, midway), 0.0);
        assert_eq!(
            handle_mix(Some(fade), Some(b), start + HANDLE_FADE),
            0.0,
            "the settled fade keeps the other slot at rest"
        );
    }

    /// Moving to a new slot mid-fade replaces the old fade: the new slot
    /// starts its own fade from the empty rest.
    #[test]
    fn entering_a_new_slot_starts_its_fade_from_rest_replacing_the_old_one() {
        let (a, b) = slots();
        let start = Instant::now();
        let fade_in_a = HandleFade::begin(None, a, true, start);
        let mid = start + HANDLE_FADE / 2;
        let fade_in_b = HandleFade::begin(Some(fade_in_a), b, true, mid);
        assert_eq!(
            handle_mix(Some(fade_in_b), Some(b), mid),
            0.0,
            "the new slot's fade starts at the empty rest"
        );
        assert_eq!(fade_in_b.slot(), b, "the fade now names the new slot");
    }

    /// A fade-out interrupted by re-entering its own slot resumes from the
    /// current share: the grip never jumps.
    #[test]
    fn a_fade_out_interrupted_by_reentry_resumes_from_its_current_share() {
        let (slot, _) = slots();
        let start = Instant::now();
        let fade_out = HandleFade::begin(None, slot, false, start);
        let mid = start + HANDLE_FADE / 2;
        let half = handle_mix(Some(fade_out), Some(slot), mid);
        assert!(
            half > 0.25 && half < 0.75,
            "midway the share sits strictly between the ends"
        );
        let resumed = HandleFade::begin(Some(fade_out), slot, true, mid);
        assert!(
            (handle_mix(Some(resumed), Some(slot), mid) - half).abs() < 1e-4,
            "re-entering a fading slot must not jump"
        );
        let later = handle_mix(Some(resumed), Some(slot), mid + HANDLE_FADE / 4);
        assert!(later > half, "the resumed fade keeps rising");
        assert_eq!(
            handle_mix(Some(resumed), Some(slot), mid + HANDLE_FADE),
            1.0
        );
    }
}
