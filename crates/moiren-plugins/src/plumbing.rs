//! Host-side realtime plumbing shared by the CLAP, VST2, and VST3 backends
//! (audit 2026-12-21, 09-k1): the two pieces every format used to build the
//! same way. [`ChannelPlan`] + [`zero_planes`] replace the three per-backend
//! construction loops (slot offsets, pointer tables, backend-owned zero
//! planes); [`refresh_aux_input`] / [`refresh_scratch_output`] replace the
//! three per-block aux substitution loops (design 27 §4.2.3–§4.2.5, R-be).
//!
//! Pure host orchestration: no ABI types, no FFI signatures, no allocation
//! in the per-block refresh path. Each backend folds the returned
//! [`AuxVerdict`] into its own entry structure (`AudioBusBuffers::
//! silenceFlags`, `ClapAudioBuffer::constant_mask`, or nothing for VST2)
//! and resolves its own slot runs — the entry tables are per-format ABI.
//!
//! Bit-equivalence contract: the refresh functions reproduce the three
//! former per-format loops sample-for-sample — same zip copy order, same
//! row-major zero-plane stamping, same silence values, same
//! `debug_assert` messages — and the tests below pin those outputs as
//! golden values transcribed from the three former sites. The per-format
//! behavior guards in `tests/plugin_ffi.rs` (ducker aux rendering in all
//! three formats, zero-allocation readouts) keep covering the end-to-end
//! RT paths.

use crate::instance::PluginAuxInput;
use crate::spec::PluginAudioBus;

/// Slot layout of one pointer-table direction: the main width first, then
/// every extra bus in descriptor order. Built once at instantiation
/// (control side); read-only afterwards.
pub(crate) struct ChannelPlan {
    /// Slot offset of each extra bus, in descriptor order: `offsets[i]` is
    /// where `buses[i]`'s channel run starts in the flat pointer table.
    offsets: Box<[usize]>,
    /// Total slot count: the main width plus every extra bus's channels.
    total_channels: usize,
}

impl ChannelPlan {
    /// `main_channels` slots for the main bus, then one run per entry of
    /// `buses` in descriptor order — the single form of the
    /// `input_slots += bus.channels` accumulation all three backends wrote.
    pub(crate) fn from_buses(main_channels: usize, buses: &[PluginAudioBus]) -> Self {
        let mut offsets = Vec::with_capacity(buses.len());
        let mut total_channels = main_channels;
        for bus in buses {
            offsets.push(total_channels);
            total_channels += bus.channels as usize;
        }
        Self {
            offsets: offsets.into_boxed_slice(),
            total_channels,
        }
    }

    /// Length the flat channel-pointer table needs for this direction.
    pub(crate) fn total_channels(&self) -> usize {
        self.total_channels
    }

    /// Slot offsets, indexed by descriptor slot (entry-table stamping).
    pub(crate) fn offsets(&self) -> &[usize] {
        &self.offsets
    }
}

/// One all-zero plane of `channels` rows × `frames` samples. Allocated at
/// instantiation and never written afterwards; rows are contiguous, so row
/// `r` starts at sample `r * frames`.
pub(crate) fn zero_plane(channels: usize, frames: usize) -> Box<[f32]> {
    vec![0.0f32; channels * frames].into_boxed_slice()
}

/// One zero plane per entry of `buses`, in descriptor order (VST3/CLAP
/// auxiliary inputs, CLAP auxiliary output scratch planes).
pub(crate) fn zero_planes(buses: &[PluginAudioBus], frames: usize) -> Box<[Box<[f32]>]> {
    buses
        .iter()
        .map(|bus| zero_plane(bus.channels as usize, frames))
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

/// Descriptor slot of the bus whose format-native index is `native`. The
/// VST3/CLAP entry tables keep one slot per *declared* bus; this maps a
/// native bus/port index back onto the layout's declaration order.
pub(crate) fn slot_of_native(buses: &[PluginAudioBus], native: usize) -> Option<usize> {
    buses.iter().position(|bus| bus.index as usize == native)
}

/// Run base of extra bus `slot` inside a flat channel-pointer table.
///
/// # Safety
///
/// `table` must point at `plan.total_channels()` initialized slots, and the
/// storage must never move while the returned base is in use (Box storage
/// in every backend). `slot` must index `plan.offsets`.
pub(crate) unsafe fn run_base(
    table: *mut *mut f32,
    plan: &ChannelPlan,
    slot: usize,
) -> *mut *mut f32 {
    // SAFETY: the caller guarantees the table spans `total_channels` slots;
    // the offsets sum (with the main width) exactly to that length, so this
    // offset stays inside the allocation and stays valid while it does.
    unsafe { table.add(plan.offsets()[slot]) }
}

/// Slot run of one extra bus inside a flat channel-pointer table — the
/// single out-of-range guard for flat tables (the VST2 defense, formerly
/// written inline): `Some` when `[offset, offset + channels)` lies inside
/// `table` beyond the main width; `None` — skip the bus, its slots keep the
/// zero-plane pointers stamped at instantiation — when the offset sits in
/// the main region, the run would overflow `usize`, or it exceeds the
/// table. A misreporting plugin must never panic the audio thread.
pub(crate) fn extra_bus_run<P: ChannelPtr>(
    table: &mut [P],
    main_channels: usize,
    offset: usize,
    channels: usize,
) -> Option<&mut [P]> {
    if offset < main_channels {
        return None;
    }
    let last = offset.checked_add(channels)?;
    table.get_mut(offset..last)
}

/// How the backend must flag one auxiliary input bus for this block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AuxVerdict {
    /// The caller's live slices are routed in: clear the silence/constant
    /// hint (`silenceFlags` 0 / `constant_mask` 0 / nothing for VST2).
    Routed,
    /// The backend-owned zero plane is routed in: raise the hint.
    Zeroed,
}

/// The channel-pointer element of a slot run: the VST3/CLAP tables hold
/// `*mut f32` (their ABIs take `*mut *mut f32`), the VST2 flat table holds
/// `*const f32` (its process contract takes `*const *const f32`). The
/// shared refresh is generic over this so every backend stores exactly the
/// pointer value it always stored — same bits, same writes, honestly typed.
pub(crate) trait ChannelPtr: Copy {
    /// The pointer for one of the caller's live channel slices.
    fn from_caller(ptr: *const f32) -> Self;
    /// The pointer for row `r` of a backend-owned zero plane.
    fn from_plane(ptr: *const f32) -> Self;
}

impl ChannelPtr for *mut f32 {
    fn from_caller(ptr: *const f32) -> Self {
        ptr.cast_mut()
    }
    fn from_plane(ptr: *const f32) -> Self {
        ptr.cast_mut()
    }
}

impl ChannelPtr for *const f32 {
    fn from_caller(ptr: *const f32) -> Self {
        ptr
    }
    fn from_plane(ptr: *const f32) -> Self {
        ptr
    }
}

/// Connected-width invariant of the caller's aux view. Kept ahead of the
/// per-bus skip so a misadapted *connected* entry trips in debug builds at
/// the same point the three former loops tripped (before the bus is
/// skipped or refreshed).
pub(crate) fn assert_connected_aux_width(
    aux_inputs: &[PluginAuxInput<'_, '_>],
    slot: usize,
    channels: usize,
) {
    if let Some(aux) = aux_inputs.get(slot) {
        debug_assert!(
            !aux.connected || aux.channels.len() == channels,
            "connected aux inputs arrive channel-adapted to the declared width",
        );
    }
}

/// Per-block refresh of one auxiliary input bus's channel-pointer run —
/// the single implementation of the R-be substitution behind all three
/// backends. A connected, width-matching caller entry feeds the run the
/// caller's channel pointers in zip order; every other entry (absent,
/// unconnected, width-mismatched) feeds it the rows of `plane` in
/// row-major order. No allocation; only pointer writes.
///
/// `plane` is this bus's own zero storage: `channels` contiguous rows of
/// `plane.len() / channels` samples each. `block_frames` only feeds the
/// per-row capacity assert.
///
/// Call-site invariants: `slots` holds exactly `channels` entries (the run
/// stamped at instantiation) and `plane` was allocated for the same
/// `channels × frames` geometry.
pub(crate) fn refresh_aux_input<P: ChannelPtr>(
    slots: &mut [P],
    plane: &[f32],
    aux_inputs: &[PluginAuxInput<'_, '_>],
    slot: usize,
    channels: usize,
    block_frames: usize,
) -> AuxVerdict {
    match aux_inputs
        .get(slot)
        .filter(|aux| aux.connected && aux.channels.len() == channels)
    {
        Some(aux) => {
            for (target, source) in slots.iter_mut().zip(aux.channels) {
                *target = P::from_caller(source.as_ptr());
            }
            AuxVerdict::Routed
        }
        None => {
            let frames = plane.len() / channels.max(1);
            debug_assert!(
                block_frames <= frames,
                "block length must not exceed the zero plane's per-row capacity",
            );
            for (row, target) in slots.iter_mut().enumerate() {
                // SAFETY: the plane holds channels × frames samples and is
                // never written; the call-site invariants tie `row < slots
                // .len() == channels`, so `row * frames` stays inside it.
                *target = P::from_plane(unsafe { plane.as_ptr().add(row * frames) });
            }
            AuxVerdict::Zeroed
        }
    }
}

/// Point a scratch output run at a cleared plane (CLAP auxiliary outputs):
/// zero the plane, then stamp its rows into `slots` row-major. Cleared
/// before every call, handed to the plugin, discarded after. A zero-width
/// bus touches nothing — including the clear — so its entry keeps the
/// empty state stamped at instantiation.
pub(crate) fn refresh_scratch_output(
    slots: &mut [*mut f32],
    plane: &mut [f32],
    channels: usize,
    block_frames: usize,
) {
    // A zero-width port has no rows to fill; its entry already reports
    // channel_count 0 from instantiation.
    if channels == 0 {
        return;
    }
    plane.fill(0.0);
    let frames = plane.len() / channels;
    debug_assert!(
        block_frames <= frames,
        "block length must not exceed the scratch plane's per-row capacity",
    );
    for (row, target) in slots.iter_mut().enumerate() {
        // SAFETY: the plane holds channels × frames samples and the
        // call-site invariant ties `row < slots.len() == channels`.
        *target = unsafe { plane.as_mut_ptr().add(row * frames) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A descriptor bus with only the fields plumbing reads (the rest are
    /// metadata the shared layer never touches).
    fn bus(index: u32, channels: u32) -> PluginAudioBus {
        PluginAudioBus {
            index,
            name: String::new(),
            channels,
            role: crate::spec::PluginBusRole::Aux,
            default_active: false,
        }
    }

    /// Golden for the construction arithmetic the three backends wrote
    /// three times (`input_slots += bus.channels`): vst3 `mod.rs` 766-771,
    /// clap `mod.rs` 651-655 / 658-663, and the vst2 flat-table sizing
    /// 514-519.
    #[test]
    fn channel_plan_offsets_match_the_former_per_backend_accumulation() {
        // VST3/CLAP input shape: main 2, then a 2-channel sidechain (native
        // bus 2) and a 1-channel aux (native bus 4).
        let layout = [bus(2, 2), bus(4, 1)];
        let plan = ChannelPlan::from_buses(2, &layout);
        assert_eq!(plan.offsets(), [2, 4]);
        assert_eq!(plan.total_channels(), 5);
        // CLAP output shape: main 2 plus one 2-channel aux output.
        let outputs = ChannelPlan::from_buses(2, &[bus(1, 2)]);
        assert_eq!(outputs.offsets(), [2]);
        assert_eq!(outputs.total_channels(), 4);
        // VST2 shape: no bus list — the extra region is main..total.
        let flat = ChannelPlan::from_buses(2, &[]);
        assert!(flat.offsets().is_empty());
        assert_eq!(flat.total_channels(), 2);
        // A zero-width bus reserves its offset but no slots.
        let zero = ChannelPlan::from_buses(2, &[bus(1, 0), bus(2, 2)]);
        assert_eq!(zero.offsets(), [2, 2]);
        assert_eq!(zero.total_channels(), 4);
    }

    /// Golden: the native-index lookup both VST3 (`mod.rs` 803-806) and
    /// CLAP (`mod.rs` 681-685) wrote inline as `position(|bus| bus.index
    /// == index)`.
    #[test]
    fn slot_of_native_maps_the_format_native_index() {
        let layout = [bus(2, 2), bus(4, 1)];
        assert_eq!(slot_of_native(&layout, 2), Some(0));
        assert_eq!(slot_of_native(&layout, 4), Some(1));
        assert_eq!(slot_of_native(&layout, 3), None);
        assert_eq!(slot_of_native(&layout, 0), None);
    }

    /// Golden: plane sizes and the never-written zero fill
    /// (`vec![0.0; channels * plane_frames]` at all three former sites;
    /// the VST2 flat plane is the many-channels form).
    #[test]
    fn zero_planes_are_all_zero_with_the_former_row_geometry() {
        let planes = zero_planes(&[bus(2, 2), bus(4, 1)], 8);
        assert_eq!(planes.len(), 2);
        assert_eq!(planes[0].len(), 2 * 8);
        assert_eq!(planes[1].len(), 8);
        assert!(planes.iter().all(|plane| plane.iter().all(|&s| s == 0.0)));
        let flat = zero_plane(4, 8);
        assert_eq!(flat.len(), 4 * 8);
        assert!(flat.iter().all(|&s| s == 0.0));
    }

    /// Golden: the run-base stamping both entry loops performed with
    /// `table.add(offset)` (vst3 `mod.rs` 810, clap `mod.rs` 691 / 726).
    #[test]
    fn run_base_lands_on_the_planned_offset() {
        let plan = ChannelPlan::from_buses(2, &[bus(2, 2), bus(4, 1)]);
        let mut table = vec![std::ptr::null_mut::<f32>(); plan.total_channels()];
        let base = table.as_mut_ptr();
        // SAFETY: the table spans plan.total_channels() slots and does not
        // move for the duration of the test.
        let second = unsafe { run_base(base, &plan, 1) };
        assert_eq!(second.addr() - base.addr(), 4 * size_of::<*mut f32>());
    }

    /// Golden: the connected arm copies caller pointers in zip order and
    /// the disconnected arm stamps plane rows row-major — the exact
    /// outputs of the three former RT loops (vst3 `mod.rs` 1044-1067,
    /// clap `mod.rs` 1021-1044, vst2 `mod.rs` 726-747). The
    /// connected-width `debug_assert` keeps tripping ahead of the refresh,
    /// so a mismatched entry is only exercised as `connected: false`.
    #[test]
    fn refresh_aux_input_matches_the_former_rt_loops() {
        let frames = 4usize;
        let plane = zero_plane(2, frames);
        let left = [1.0f32; 4];
        let right = [2.0f32; 4];
        let matched: &[&[f32]] = &[&left, &right];
        let narrow: &[&[f32]] = &[&left];

        // Connected + width-matched: caller pointers, in zip order.
        let connected = [PluginAuxInput {
            channels: matched,
            connected: true,
        }];
        let disconnected = [PluginAuxInput {
            channels: matched,
            connected: false,
        }];
        let mut slots: [*mut f32; 2] = [1 as _, 1 as _];
        assert_eq!(
            refresh_aux_input(&mut slots, &plane, &connected, 0, 2, frames),
            AuxVerdict::Routed
        );
        assert_eq!(slots[0], left.as_ptr().cast_mut());
        assert_eq!(slots[1], right.as_ptr().cast_mut());

        // Unconnected: the plane's rows, row-major.
        let mut slots: [*mut f32; 2] = [1 as _, 1 as _];
        assert_eq!(
            refresh_aux_input(&mut slots, &plane, &disconnected, 0, 2, frames),
            AuxVerdict::Zeroed
        );
        assert_eq!(slots[0], plane.as_ptr().cast_mut());
        assert_eq!(slots[1], plane[frames..].as_ptr().cast_mut());
        assert_eq!(slots[1].addr() - slots[0].addr(), frames * size_of::<f32>());

        // Width mismatch on an (unconnected) entry: served from the plane.
        let mismatched = [PluginAuxInput {
            channels: narrow,
            connected: false,
        }];
        let mut slots: [*mut f32; 2] = [1 as _, 1 as _];
        assert_eq!(
            refresh_aux_input(&mut slots, &plane, &mismatched, 0, 2, frames),
            AuxVerdict::Zeroed
        );
        assert_eq!(slots[0], plane.as_ptr().cast_mut());
        assert_eq!(slots[1], plane[frames..].as_ptr().cast_mut());

        // Absent entry (the view is shorter than the layout): the plane.
        let mut slots: [*mut f32; 2] = [1 as _, 1 as _];
        assert_eq!(
            refresh_aux_input(&mut slots, &plane, &[], 0, 2, frames),
            AuxVerdict::Zeroed
        );
        assert_eq!(slots[0], plane.as_ptr().cast_mut());
        assert_eq!(slots[1], plane[frames..].as_ptr().cast_mut());

        // Zero-width bus: no rows, nothing written, verdict still formed.
        let empty_plane = zero_plane(0, frames);
        let mut slots: [*mut f32; 0] = [];
        let zero_width: &[&[f32]] = &[];
        let connected_zero = [PluginAuxInput {
            channels: zero_width,
            connected: true,
        }];
        assert_eq!(
            refresh_aux_input(&mut slots, &empty_plane, &connected_zero, 0, 0, 0),
            AuxVerdict::Routed
        );
        assert_eq!(
            refresh_aux_input(&mut slots, &empty_plane, &[], 0, 0, 0),
            AuxVerdict::Zeroed
        );
    }

    /// Golden: the VST2 out-of-range defense (`mod.rs` 716-725) — the
    /// main-region gate, the `checked_add`, the exact-range slice — with
    /// untouched slots on every skip path.
    #[test]
    fn extra_bus_run_keeps_the_vst2_skip_semantics() {
        // Slot identities are addresses into one live buffer, so the run
        // contents can be compared without fabricating raw pointers.
        let mut slots = [0.0f32; 6];
        let mut table: Vec<*mut f32> = slots.iter_mut().map(|s| s as *mut f32).collect();
        let slots_2_4: Vec<*mut f32> = table[2..4].to_vec();
        let slot_5 = table[5];
        let original = table.clone();

        // In range beyond the main width: the run covers slots 2..4.
        let run = extra_bus_run(&mut table, 2, 2, 2).expect("in range");
        assert_eq!(run.to_vec(), slots_2_4);

        // Inside the main region: skipped.
        assert!(extra_bus_run(&mut table, 2, 1, 2).is_none());
        // Run beyond the table: skipped, slots untouched.
        assert!(extra_bus_run(&mut table, 2, 2, 5).is_none());
        // Offset arithmetic overflow: skipped.
        assert!(extra_bus_run(&mut table, 2, usize::MAX, 1).is_none());
        // Zero-width bus at the very end: an empty run, not a skip.
        let run = extra_bus_run(&mut table, 2, 6, 0).expect("empty run at the end");
        assert!(run.is_empty());
        // Single-slot bus at the end: still reachable.
        let run = extra_bus_run(&mut table, 2, 5, 1).expect("last slot");
        assert_eq!(run.to_vec(), vec![slot_5]);
        // None of the skips above wrote anything.
        assert_eq!(table, original);

        // The same defense over the VST2 table's const-pointer element.
        let const_slots = [0.0f32; 4];
        let mut const_table: Vec<*const f32> =
            const_slots.iter().map(|s| s as *const f32).collect();
        let const_2_4: Vec<*const f32> = const_table[2..4].to_vec();
        let run = extra_bus_run(&mut const_table, 2, 2, 2).expect("in range");
        assert_eq!(run.to_vec(), const_2_4);
        assert!(extra_bus_run(&mut const_table, 2, 1, 3).is_none());
    }

    /// Golden: the CLAP scratch-output loop (`mod.rs` 1049-1074) — clear
    /// the plane, then stamp its rows row-major; a zero-width bus touches
    /// nothing, including the clear.
    #[test]
    fn refresh_scratch_output_clears_then_stamps_rows() {
        let frames = 4usize;
        let mut plane = vec![9.0f32; 2 * frames];
        let mut slots: [*mut f32; 2] = [1 as _, 1 as _];
        refresh_scratch_output(&mut slots, &mut plane, 2, frames);
        assert!(plane.iter().all(|&s| s == 0.0));
        assert_eq!(slots[0], plane.as_mut_ptr());
        assert_eq!(slots[1].addr() - slots[0].addr(), frames * size_of::<f32>());

        // Zero width: neither the plane nor the run is touched.
        let mut untouched: [*mut f32; 1] = [1 as _];
        let mut dirty = vec![7.0f32; 4];
        refresh_scratch_output(&mut untouched, &mut dirty, 0, frames);
        assert_eq!(dirty[0], 7.0);
        assert_eq!(untouched[0], 1 as _);
    }
}
