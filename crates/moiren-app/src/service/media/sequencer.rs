//! Play-mode sequencer: decides which track plays next or previous for the
//! four play modes. Pure index math over a caller-owned track list plus a
//! `missing` set; no I/O, no threads, `std` only. The engine-side seamless
//! replay for SingleLoop is handled elsewhere — this module only provides the
//! semantic fallback.

use serde::{Deserialize, Serialize};
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

/// The four play modes, in the order the mode button cycles through. The
/// serde names are the persisted form in project documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    #[default]
    Sequential,
    SingleLoop,
    ListLoop,
    Shuffle,
}

impl PlayMode {
    /// Icon button rotation order: Sequential → SingleLoop → ListLoop →
    /// Shuffle → Sequential.
    pub fn next(self) -> Self {
        match self {
            PlayMode::Sequential => PlayMode::SingleLoop,
            PlayMode::SingleLoop => PlayMode::ListLoop,
            PlayMode::ListLoop => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::Sequential,
        }
    }
}

/// User-facing step direction for [`step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Backward,
}

/// Random source for shuffle: xorshift64* (Marsaglia), three shift/xor steps
/// followed by a multiplicative scramble. Chosen because it is tiny, needs no
/// large tables or external crates, and is trivially seedable and
/// reproducible for tests; its period (2^64−1) is far beyond what a playlist
/// shuffle ever touches. The state must never be zero (xorshift is stuck at
/// zero), which both constructors enforce.
#[derive(Debug, Clone)]
pub struct ShuffleRng {
    state: u64,
}

impl ShuffleRng {
    /// Seed from wall-clock nanoseconds plus stack and heap address jitter
    /// (ASLR makes both differ between runs, so two starts within the same
    /// nanosecond still diverge).
    pub fn from_entropy() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|since| since.as_nanos() as u64)
            .unwrap_or(0);
        let stack_probe = nanos ^ 0x5EED_CAFE;
        let stack_jitter = &stack_probe as *const u64 as u64;
        let heap_probe = Box::new(0u8);
        let heap_jitter = &*heap_probe as *const u8 as u64;
        drop(heap_probe);
        Self::seeded(nanos ^ stack_jitter.rotate_left(17) ^ heap_jitter.rotate_left(47))
    }

    /// Fixed seed for reproducible tests.
    pub fn seeded(seed: u64) -> Self {
        // xorshift64* must not start at zero.
        let state = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self { state }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform value in `0..bound`; `bound == 0` yields 0. Rejection sampling
    /// removes the modulo bias a plain `% bound` would introduce.
    pub fn next_below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        let bound = bound as u64;
        // Accepting only values below `u64::MAX - (u64::MAX % bound)` makes
        // the accepted range an exact multiple of `bound`, so `value % bound`
        // is uniform. The rejection probability is < bound / 2^64.
        let accept_below = u64::MAX - (u64::MAX % bound);
        loop {
            let value = self.next_u64();
            if value < accept_below {
                return (value % bound) as usize;
            }
        }
    }
}

/// Newest history entries kept for Backward stepping. Every manual Next press
/// appends to `history`, so without a bound it would grow for as long as the
/// app runs; 4096 entries (32 KiB) is far beyond any real "go back" run.
const MAX_HISTORY: usize = 4096;

/// Shuffle bookkeeping. `bag` holds upcoming indices with the next one to pop
/// at the END of the vec; `history` holds previously played indices with the
/// most recent at the end. Entries are in range and playable at insertion
/// time; entries that went stale (the list shrank or a track went missing)
/// are discarded when popped, never returned as a new current track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShuffleState {
    pub history: Vec<usize>,
    pub bag: Vec<usize>,
}

impl ShuffleState {
    /// Forget everything; both directions start fresh.
    pub fn reset(&mut self) {
        self.history.clear();
        self.bag.clear();
    }

    /// Rebuild the bag from scratch: every index in `0..len` that is playable
    /// (not in `missing`) and not equal to `exclude`, Fisher–Yates shuffled
    /// with `rng`. When at least two tracks land in the bag, the LAST
    /// element — the next one to pop — is forced away from `avoid`, so the
    /// track that just played is not drawn again immediately. With one or
    /// zero usable tracks the constraint is unenforceable and dropped.
    pub fn refill(
        &mut self,
        len: usize,
        exclude: Option<usize>,
        avoid: Option<usize>,
        missing: &[usize],
        rng: &mut ShuffleRng,
    ) {
        let playable = playable_mask(len, missing);
        self.bag.clear();
        for (index, &is_playable) in playable.iter().enumerate() {
            if !is_playable || Some(index) == exclude {
                continue;
            }
            self.bag.push(index);
        }
        // Uniform over permutations regardless of which end pops first.
        for i in (1..self.bag.len()).rev() {
            let j = rng.next_below(i + 1);
            self.bag.swap(i, j);
        }
        if self.bag.len() < 2 {
            return;
        }
        let last = self.bag.len() - 1;
        if Some(self.bag[last]) == avoid {
            // Indices are unique, so some earlier slot differs from `avoid`.
            if let Some(swap_with) = self.bag.iter().take(last).position(|&i| Some(i) != avoid) {
                self.bag.swap(last, swap_with);
            }
        }
    }
}

/// `true` for playable indices; normalizes an unordered `missing` list that
/// may contain duplicates and out-of-range values.
fn playable_mask(len: usize, missing: &[usize]) -> Vec<bool> {
    let mut mask = vec![true; len];
    for &index in missing {
        if index < len {
            mask[index] = false;
        }
    }
    mask
}

/// Number of playable (not missing) tracks in a list of `len` entries.
pub fn playable(len: usize, missing: &[usize]) -> usize {
    playable_mask(len, missing)
        .into_iter()
        .filter(|ok| *ok)
        .count()
}

/// Track finished: pick the continuation, or `None` to stop.
///
/// - Sequential: first playable track strictly after `current`, no wrap; the
///   end of the list stops playback.
/// - SingleLoop: `current` again while it stays playable, otherwise `None`
///   (seamless replay happens on the engine thread; this is the fallback).
/// - ListLoop: wraps back to the start; `None` only when nothing is playable.
/// - Shuffle: pops the bag, refilling it when empty with `avoid = current`.
///
/// An empty list, an empty playable set, or an out-of-range `current` in
/// Sequential with nothing after it yield `None`. Finishing never touches
/// `history`: the contract keeps automatic continuation and manual stepping
/// independent, so Prev goes to the previous manual entry.
pub fn advance_on_finish(
    mode: PlayMode,
    current: Option<usize>,
    len: usize,
    shuffle: &mut ShuffleState,
    missing: &[usize],
    rng: &mut ShuffleRng,
) -> Option<usize> {
    if len == 0 || playable(len, missing) == 0 {
        return None;
    }
    // Out-of-range current counts as "no current".
    let current = current.filter(|&index| index < len);
    let mask = playable_mask(len, missing);
    match mode {
        PlayMode::Sequential => {
            let start = current.map_or(0, |index| index + 1);
            (start..len).find(|&index| mask[index])
        }
        PlayMode::SingleLoop => current.filter(|&index| mask[index]),
        PlayMode::ListLoop => {
            let start = current.map_or(0, |index| index + 1);
            (0..len)
                .map(|offset| (start + offset) % len)
                .find(|&index| mask[index])
        }
        // The finished track stays eligible inside the bag, but the `avoid`
        // constraint keeps it from being the very next draw.
        PlayMode::Shuffle => Some(pop_from_bag(shuffle, len, current, missing, rng)),
    }
}

/// User pressed previous/next; `None` means nothing is playable.
///
/// - Sequential / SingleLoop / ListLoop: cyclic one-track move in
///   `[0, len)`, skipping missing tracks; identical for all three because
///   they only differ in what happens when a track finishes.
/// - Shuffle Forward: push `current` onto `history`, then pop the bag
///   (refill with `avoid = current` when empty).
/// - Shuffle Backward: pop `history` as the new current; the displaced
///   current goes back to the bag END so a following Forward pops it again,
///   which makes the two directions round-trip to the same track without
///   repeating or losing one. With empty history it falls back to the linear
///   previous track (same rule as the linear modes).
pub fn step(
    mode: PlayMode,
    current: Option<usize>,
    len: usize,
    direction: Direction,
    shuffle: &mut ShuffleState,
    missing: &[usize],
    rng: &mut ShuffleRng,
) -> Option<usize> {
    if len == 0 || playable(len, missing) == 0 {
        return None;
    }
    // Out-of-range current counts as "no current".
    let current = current.filter(|&index| index < len);
    let mask = playable_mask(len, missing);
    match mode {
        PlayMode::Sequential | PlayMode::SingleLoop | PlayMode::ListLoop => match direction {
            Direction::Forward => match current {
                Some(from) => Some(cyclic_step(from, len, &mask, Direction::Forward)),
                None => (0..len).find(|&index| mask[index]),
            },
            Direction::Backward => match current {
                Some(from) => Some(cyclic_step(from, len, &mask, Direction::Backward)),
                None => (0..len).rev().find(|&index| mask[index]),
            },
        },
        PlayMode::Shuffle => match direction {
            Direction::Forward => {
                // Record where we were so Backward can come back. A missing
                // current is not recorded: there is nothing to return to.
                if let Some(from) = current.filter(|&index| mask[index]) {
                    shuffle.history.push(from);
                    // Bounded: only the newest entries stay reachable.
                    if shuffle.history.len() > MAX_HISTORY {
                        shuffle.history.remove(0);
                    }
                }
                Some(pop_from_bag(shuffle, len, current, missing, rng))
            }
            Direction::Backward => {
                if let Some(previous) = pop_playable_history(shuffle, len, missing) {
                    // Round trip: the displaced current lands at the bag end,
                    // becoming the next Forward draw.
                    if let Some(from) = current.filter(|&index| mask[index]) {
                        shuffle.bag.push(from);
                    }
                    Some(previous)
                } else {
                    // Empty history: walk one track back in list order, keep
                    // the new current out of the bag, and park the displaced
                    // current at the bag end so a following Forward returns
                    // to where we were.
                    let previous = match current {
                        Some(from) => cyclic_step(from, len, &mask, Direction::Backward),
                        None => (0..len).rev().find(|&index| mask[index])?,
                    };
                    shuffle.bag.retain(|&index| index != previous);
                    if let Some(from) = current.filter(|&index| mask[index]) {
                        shuffle.bag.push(from);
                    }
                    Some(previous)
                }
            }
        },
    }
}

/// Cyclic one-track move from `from`, skipping missing tracks. Walks at most
/// `len` steps; callers guarantee at least one playable track, so a usable
/// index is always found.
fn cyclic_step(from: usize, len: usize, mask: &[bool], direction: Direction) -> usize {
    for distance in 1..=len {
        let index = match direction {
            Direction::Forward => (from + distance) % len,
            Direction::Backward => (from + len - distance) % len,
        };
        if mask[index] {
            return index;
        }
    }
    from
}

/// Pop the next shuffle track from the bag, refilling when empty. Stale
/// entries (out of range or gone missing since insertion) are discarded.
/// Always succeeds because callers checked that at least one track is
/// playable and `refill` never excludes anything.
fn pop_from_bag(
    shuffle: &mut ShuffleState,
    len: usize,
    avoid: Option<usize>,
    missing: &[usize],
    rng: &mut ShuffleRng,
) -> usize {
    let mask = playable_mask(len, missing);
    loop {
        if shuffle.bag.is_empty() {
            shuffle.refill(len, None, avoid, missing, rng);
        }
        let Some(candidate) = shuffle.bag.pop() else {
            // Unreachable while any track is playable; fall back to the first
            // playable index instead of spinning.
            return (0..len).find(|&index| mask[index]).unwrap_or(0);
        };
        if candidate < len && mask[candidate] {
            return candidate;
        }
    }
}

/// Pop the most recent history entry that is still in range and playable,
/// discarding stale ones; `None` when no usable entry remains.
fn pop_playable_history(
    shuffle: &mut ShuffleState,
    len: usize,
    missing: &[usize],
) -> Option<usize> {
    let mask = playable_mask(len, missing);
    while let Some(candidate) = shuffle.history.pop() {
        if candidate < len && mask[candidate] {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_mode_next_rotates_through_the_four_modes_in_button_order() {
        assert_eq!(PlayMode::Sequential.next(), PlayMode::SingleLoop);
        assert_eq!(PlayMode::SingleLoop.next(), PlayMode::ListLoop);
        assert_eq!(PlayMode::ListLoop.next(), PlayMode::Shuffle);
        assert_eq!(PlayMode::Shuffle.next(), PlayMode::Sequential);
        // Four presses from anywhere come back around the full cycle.
        assert_eq!(
            PlayMode::Shuffle.next().next().next().next(),
            PlayMode::Shuffle
        );
    }

    #[test]
    fn sequential_finish_stops_after_the_last_track_and_skips_missing() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(1);
        let missing = [3];
        // Jumps over the missing track right after current.
        assert_eq!(
            advance_on_finish(
                PlayMode::Sequential,
                Some(2),
                5,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(4)
        );
        // End of list without wrap: stop.
        assert_eq!(
            advance_on_finish(
                PlayMode::Sequential,
                Some(4),
                5,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            None
        );
    }

    #[test]
    fn linear_step_walks_cyclically_skipping_missing_in_both_directions() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(2);
        let missing = [1, 2];
        for mode in [
            PlayMode::Sequential,
            PlayMode::SingleLoop,
            PlayMode::ListLoop,
        ] {
            assert_eq!(
                step(
                    mode,
                    Some(0),
                    5,
                    Direction::Forward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                Some(3)
            );
            assert_eq!(
                step(
                    mode,
                    Some(3),
                    5,
                    Direction::Forward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                Some(4)
            );
            assert_eq!(
                step(
                    mode,
                    Some(4),
                    5,
                    Direction::Forward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                Some(0)
            );
            assert_eq!(
                step(
                    mode,
                    Some(0),
                    5,
                    Direction::Backward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                Some(4)
            );
            assert_eq!(
                step(
                    mode,
                    Some(3),
                    5,
                    Direction::Backward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                Some(0)
            );
        }
    }

    #[test]
    fn list_loop_finish_wraps_back_to_the_first_playable_track() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(3);
        let missing = [0];
        // From the last track the wrap lands past the missing first track.
        assert_eq!(
            advance_on_finish(
                PlayMode::ListLoop,
                Some(3),
                4,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(1)
        );
        assert_eq!(
            advance_on_finish(
                PlayMode::ListLoop,
                Some(1),
                4,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(2)
        );
    }

    #[test]
    fn single_loop_finish_replays_the_current_track_or_stops() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(4);
        assert_eq!(
            advance_on_finish(
                PlayMode::SingleLoop,
                Some(2),
                5,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(2)
        );
        // Current gone missing: no fallback to another track.
        let missing = [2];
        assert_eq!(
            advance_on_finish(
                PlayMode::SingleLoop,
                Some(2),
                5,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            None
        );
        assert_eq!(
            advance_on_finish(PlayMode::SingleLoop, None, 5, &mut shuffle, &[], &mut rng),
            None
        );
    }

    #[test]
    fn all_missing_tracks_yield_none_for_every_mode_and_direction() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(5);
        let missing = [0, 1, 2];
        for mode in [
            PlayMode::Sequential,
            PlayMode::SingleLoop,
            PlayMode::ListLoop,
            PlayMode::Shuffle,
        ] {
            assert_eq!(
                advance_on_finish(mode, Some(1), 3, &mut shuffle, &missing, &mut rng),
                None
            );
            assert_eq!(
                step(
                    mode,
                    Some(1),
                    3,
                    Direction::Forward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                None
            );
            assert_eq!(
                step(
                    mode,
                    Some(1),
                    3,
                    Direction::Backward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                None
            );
        }
        assert_eq!(playable(3, &missing), 0);
    }

    #[test]
    fn empty_list_returns_none_for_every_action_without_panicking() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(6);
        for mode in [
            PlayMode::Sequential,
            PlayMode::SingleLoop,
            PlayMode::ListLoop,
            PlayMode::Shuffle,
        ] {
            assert_eq!(
                advance_on_finish(mode, Some(0), 0, &mut shuffle, &[], &mut rng),
                None
            );
            assert_eq!(
                advance_on_finish(mode, None, 0, &mut shuffle, &[], &mut rng),
                None
            );
            assert_eq!(
                step(
                    mode,
                    Some(0),
                    0,
                    Direction::Forward,
                    &mut shuffle,
                    &[],
                    &mut rng
                ),
                None
            );
            assert_eq!(
                step(
                    mode,
                    Some(0),
                    0,
                    Direction::Backward,
                    &mut shuffle,
                    &[],
                    &mut rng
                ),
                None
            );
        }
        assert_eq!(playable(0, &[]), 0);
    }

    #[test]
    fn single_track_list_behaves_for_every_mode_and_direction() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(7);
        // Only track playable: sequential stops at the end, the looping modes
        // and shuffle come back to the same track.
        assert_eq!(
            advance_on_finish(
                PlayMode::Sequential,
                Some(0),
                1,
                &mut shuffle,
                &[],
                &mut rng
            ),
            None
        );
        assert_eq!(
            advance_on_finish(
                PlayMode::SingleLoop,
                Some(0),
                1,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(0)
        );
        assert_eq!(
            advance_on_finish(PlayMode::ListLoop, Some(0), 1, &mut shuffle, &[], &mut rng),
            Some(0)
        );
        assert_eq!(
            advance_on_finish(PlayMode::Shuffle, Some(0), 1, &mut shuffle, &[], &mut rng),
            Some(0)
        );
        assert_eq!(
            step(
                PlayMode::Sequential,
                Some(0),
                1,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(0)
        );
        assert_eq!(
            step(
                PlayMode::Sequential,
                Some(0),
                1,
                Direction::Backward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(0)
        );
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(0),
                1,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(0)
        );
        let mut fresh = ShuffleState::default();
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(0),
                1,
                Direction::Backward,
                &mut fresh,
                &[],
                &mut rng
            ),
            Some(0)
        );
        // Same list but the track missing: everything stops.
        let missing = [0];
        for mode in [
            PlayMode::Sequential,
            PlayMode::SingleLoop,
            PlayMode::ListLoop,
            PlayMode::Shuffle,
        ] {
            assert_eq!(
                advance_on_finish(mode, Some(0), 1, &mut shuffle, &missing, &mut rng),
                None
            );
            assert_eq!(
                step(
                    mode,
                    Some(0),
                    1,
                    Direction::Forward,
                    &mut shuffle,
                    &missing,
                    &mut rng
                ),
                None
            );
        }
    }

    #[test]
    fn out_of_range_current_is_treated_as_no_current() {
        let mut shuffle = ShuffleState::default();
        let mut rng = ShuffleRng::seeded(8);
        let missing = [1];
        // Forward starts at the first playable track.
        assert_eq!(
            step(
                PlayMode::Sequential,
                Some(99),
                4,
                Direction::Forward,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(0)
        );
        assert_eq!(
            advance_on_finish(
                PlayMode::Sequential,
                Some(99),
                4,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(0)
        );
        // Backward starts at the last playable track.
        assert_eq!(
            step(
                PlayMode::Sequential,
                Some(99),
                4,
                Direction::Backward,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(3)
        );
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(99),
                4,
                Direction::Backward,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(3)
        );
        // Shuffle Forward still yields a playable track with no current.
        let next = step(
            PlayMode::Shuffle,
            Some(99),
            4,
            Direction::Forward,
            &mut shuffle,
            &missing,
            &mut rng,
        );
        assert!(next.is_some() && next.unwrap() != 1);
    }

    #[test]
    fn shuffle_refill_builds_a_full_bag_and_enforces_avoid_on_the_first_pop() {
        let mut rng = ShuffleRng::seeded(9);
        let mut shuffle = ShuffleState::default();
        shuffle.refill(5, None, Some(4), &[], &mut rng);
        assert_eq!(shuffle.bag.len(), 5);
        let mut sorted = shuffle.bag.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4]);
        // The bag end pops first and must not be the avoided track.
        assert_ne!(shuffle.bag[4], 4);
        // `exclude` keeps an index out of the bag entirely.
        shuffle.refill(5, Some(2), None, &[], &mut rng);
        assert_eq!(shuffle.bag.len(), 4);
        assert!(!shuffle.bag.contains(&2));
        // Missing indices are excluded too.
        shuffle.refill(5, None, None, &[1, 3], &mut rng);
        let mut sorted = shuffle.bag.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 2, 4]);
        // `avoid` cannot be enforced with a single usable track.
        shuffle.refill(2, None, Some(0), &[1], &mut rng);
        assert_eq!(shuffle.bag, vec![0]);
        // Nor with an empty list.
        shuffle.refill(0, None, Some(0), &[], &mut rng);
        assert!(shuffle.bag.is_empty());
    }

    #[test]
    fn shuffle_bag_is_drained_before_it_is_refilled() {
        let mut rng = ShuffleRng::seeded(10);
        let mut shuffle = ShuffleState::default();
        let mut drawn = Vec::new();
        let mut current = Some(0usize);
        for expected_bag_len in [3, 2, 1, 0] {
            let next =
                advance_on_finish(PlayMode::Shuffle, current, 4, &mut shuffle, &[], &mut rng)
                    .expect("playable tracks exist");
            assert_ne!(Some(next), current, "consecutive draws must differ");
            assert_eq!(
                shuffle.bag.len(),
                expected_bag_len,
                "bag must drain before refilling"
            );
            drawn.push(next);
            current = Some(next);
        }
        // The first bag was one full permutation without repeats.
        let mut sorted = drawn.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3]);
        // The next draw finds an empty bag and refills.
        let next = advance_on_finish(PlayMode::Shuffle, current, 4, &mut shuffle, &[], &mut rng)
            .expect("playable tracks exist");
        assert_ne!(
            Some(next),
            current,
            "refill keeps avoid away from the first pop"
        );
        assert_eq!(shuffle.bag.len(), 3);
    }

    #[test]
    fn shuffle_finish_never_repeats_the_track_that_just_played() {
        for len in 2..=6usize {
            let mut rng = ShuffleRng::seeded(100 + len as u64);
            let mut shuffle = ShuffleState::default();
            let mut current = Some(0usize);
            for step_index in 0..30 {
                let next =
                    advance_on_finish(PlayMode::Shuffle, current, len, &mut shuffle, &[], &mut rng)
                        .expect("playable tracks exist");
                assert_ne!(
                    Some(next),
                    current,
                    "repeat after {step_index} steps at len {len}"
                );
                current = Some(next);
            }
        }
        // Same guarantee with one track missing, as long as at least two
        // remain playable.
        let mut rng = ShuffleRng::seeded(11);
        let mut shuffle = ShuffleState::default();
        let missing = [2];
        let mut current = Some(0usize);
        for _ in 0..30 {
            let next = advance_on_finish(
                PlayMode::Shuffle,
                current,
                4,
                &mut shuffle,
                &missing,
                &mut rng,
            )
            .expect("playable tracks exist");
            assert_ne!(Some(next), current);
            current = Some(next);
        }
    }

    #[test]
    fn shuffle_prev_and_next_round_trip_back_to_the_same_track() {
        let mut rng = ShuffleRng::seeded(12);
        let mut shuffle = ShuffleState::default();
        let len = 6;
        let mut visited = vec![2usize];
        let mut current = Some(2usize);
        for _ in 0..4 {
            current = step(
                PlayMode::Shuffle,
                current,
                len,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng,
            );
            let next = current.expect("playable tracks exist");
            assert_ne!(
                next,
                *visited.last().expect("non-empty"),
                "consecutive tracks differ"
            );
            visited.push(next);
        }
        // Walking back undoes one forward step at a time, ending at the start.
        for expected in visited.iter().rev().skip(1) {
            current = step(
                PlayMode::Shuffle,
                current,
                len,
                Direction::Backward,
                &mut shuffle,
                &[],
                &mut rng,
            );
            assert_eq!(current, Some(*expected));
        }
        assert_eq!(current, Some(2));
        // The displaced tracks sit at the bag end in order, so stepping
        // forward again replays the exact same path.
        for expected in &visited[1..] {
            current = step(
                PlayMode::Shuffle,
                current,
                len,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng,
            );
            assert_eq!(current, Some(*expected));
        }
    }

    #[test]
    fn shuffle_backward_with_empty_history_falls_back_to_the_linear_previous_track() {
        let mut rng = ShuffleRng::seeded(13);
        // No Forward yet: Backward walks one track back in list order and a
        // following Forward returns to where we were.
        let mut shuffle = ShuffleState::default();
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(3),
                5,
                Direction::Backward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(2)
        );
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(2),
                5,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(3)
        );
        // The fallback skips missing tracks too.
        let mut shuffle = ShuffleState::default();
        let missing = [1, 2];
        assert_eq!(
            step(
                PlayMode::Shuffle,
                Some(3),
                5,
                Direction::Backward,
                &mut shuffle,
                &missing,
                &mut rng
            ),
            Some(0)
        );
        // No current at all: start from the last playable track.
        let mut shuffle = ShuffleState::default();
        assert_eq!(
            step(
                PlayMode::Shuffle,
                None,
                5,
                Direction::Backward,
                &mut shuffle,
                &[],
                &mut rng
            ),
            Some(4)
        );
    }

    #[test]
    fn reset_clears_history_and_bag() {
        let mut rng = ShuffleRng::seeded(14);
        let mut shuffle = ShuffleState::default();
        step(
            PlayMode::Shuffle,
            Some(0),
            4,
            Direction::Forward,
            &mut shuffle,
            &[],
            &mut rng,
        );
        step(
            PlayMode::Shuffle,
            Some(1),
            4,
            Direction::Forward,
            &mut shuffle,
            &[],
            &mut rng,
        );
        assert!(!shuffle.history.is_empty());
        assert!(!shuffle.bag.is_empty());
        shuffle.reset();
        assert_eq!(shuffle, ShuffleState::default());
    }

    #[test]
    fn shuffle_history_is_bounded_and_backward_still_works_at_the_bound() {
        let mut rng = ShuffleRng::seeded(18);
        let mut shuffle = ShuffleState::default();
        let mut current = Some(0usize);
        let presses = MAX_HISTORY + 100;
        for _ in 0..presses {
            current = step(
                PlayMode::Shuffle,
                current,
                3,
                Direction::Forward,
                &mut shuffle,
                &[],
                &mut rng,
            );
            assert!(current.is_some());
        }
        assert_eq!(shuffle.history.len(), MAX_HISTORY);
        // The oldest entries were dropped, but every step walked since is
        // still undone by as many Backward presses.
        for _ in 0..MAX_HISTORY {
            current = step(
                PlayMode::Shuffle,
                current,
                3,
                Direction::Backward,
                &mut shuffle,
                &[],
                &mut rng,
            );
            assert!(current.is_some());
        }
        assert!(shuffle.history.is_empty());
    }

    #[test]
    fn playable_count_normalizes_an_unordered_missing_list() {
        assert_eq!(playable(6, &[9, 2, 2, 1]), 4);
        assert_eq!(playable(6, &[]), 6);
    }

    #[test]
    fn seeded_rng_reproduces_the_same_sequence() {
        let mut a = ShuffleRng::seeded(42);
        let mut b = ShuffleRng::seeded(42);
        let mut c = ShuffleRng::seeded(43);
        let sequence_a: Vec<usize> = (0..16).map(|_| a.next_below(97)).collect();
        let sequence_b: Vec<usize> = (0..16).map(|_| b.next_below(97)).collect();
        let sequence_c: Vec<usize> = (0..16).map(|_| c.next_below(97)).collect();
        assert_eq!(sequence_a, sequence_b);
        assert_ne!(sequence_a, sequence_c);
        // A zero seed is legal and does not stall the generator.
        let mut zero = ShuffleRng::seeded(0);
        assert_eq!(zero.next_below(3), ShuffleRng::seeded(0).next_below(3));
    }

    #[test]
    fn next_below_is_uniform_and_respects_its_bound() {
        assert_eq!(ShuffleRng::seeded(15).next_below(0), 0);
        let mut rng = ShuffleRng::seeded(16);
        for _ in 0..200 {
            assert_eq!(rng.next_below(1), 0);
        }
        let mut rng = ShuffleRng::seeded(17);
        let mut counts = [0usize; 5];
        for _ in 0..2500 {
            let value = rng.next_below(5);
            assert!(value < 5);
            counts[value] += 1;
        }
        // Exact uniformity comes from the rejection sampling; this loose band
        // only catches gross skew (expected ~500 per bucket).
        for count in counts {
            assert!(count > 300, "bucket skew: {counts:?}");
        }
    }

    #[test]
    fn from_entropy_produces_a_working_generator() {
        let mut rng = ShuffleRng::from_entropy();
        assert_eq!(rng.next_below(1), 0);
        let mut seen = [false; 4];
        for _ in 0..200 {
            seen[rng.next_below(4)] = true;
        }
        assert!(seen.iter().all(|seen| *seen));
    }
}
