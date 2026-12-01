# Virtual boundary jitter, drift and stall models

Date: 2026-12-01, Asia/Shanghai. Source base: `integrate/minimal-io-latency-20261104`
@ `9d08631c`. Host-only deterministic software models of the VAD virtual
boundaries. No native audio, driver, device, target machine or physical
measurement runs; nothing here is native qualification or a latency result.
This closes the "deterministic phase/packet-size/jitter/drift/recovery models
first" item of S5 in `docs/vad-low-latency-goals-2026-10-28.md` for the
virtual boundary layer only.

## Scope And Models

`crates/moiren-windows-audio/src/virtual_owner/boundary/phase_tests/jitter_stall.rs`
drives the production `VirtualPlaybackSource` and `VirtualMicrophoneSink`
(servo, FIR, carriers, probes) from the test thread through the same
`CallbackBuffer` fixture as the existing phase matrix. Every "random"
lateness comes from a per-case LCG, so a failure reproduces from its seed.
Both Engine-side calls run under `assert_allocates_nothing`.

The native side is modelled as a packet cadence: packet `k` due at
`phase + k * packet` native frames plus a drawn lateness in `0..=late`. A
stall withholds whole packets; a late worker releases them back-to-back with
the first on-time packet (`catch_up`), while a device-paced microphone client
that fell behind never back-orders its reads (no catch-up), matching
`pcm_worker`'s "never a burst" submission rule. Drift scales native time per
Engine callback by `1 + ppm`.

Both carriers prime at the single-wake admission the provider reserves in
`VirtualBufferOptions::prepare_budget`: `target = transfer + 32 + packet + late`
with capacity 4800. The Engine recovery-burst demand (`recovery_cap_periods`)
is not driven here; `virtual_owner/owner/tests/burst.rs` and
`tests/virtual_budget.rs` own it.

## Results

| Model | Cases | Result |
| --- | --- | --- |
| `seeded_lateness_within_the_declared_gap_never_starves_or_overflows` | rate {44.1k, 48k} x block {64, 256} x packet {64, 240, 480} x late {0, 96, packet} x ppm {-200, 200} x seed {1, 2} = 144 | zero xruns, zero silent packets, zero carrier overflow; every level within `packet + transfer + 32 + late` of target |
| `lateness_beyond_the_declared_gap_is_counted` | 3 seeds, target admits 0 late, draws up to 2 packets late | playback starves and every starved callback is exactly one xrun; no silent microphone callback; correction stays inside 2000 ppm |
| `sustained_drift_moves_both_levels_monotonically_and_counts_loss_at_the_authority_limit` | block 128, packet 480, target 673, 3000 callbacks | see the table below |
| `playback_stall_catch_up_is_counted_fits_the_carrier_and_drains_back` | packet {64, 240, 480} x stall {1, 2, 4, 8} packets | stalls up to one transfer never starve; longer stalls cost at most one xrun per starved callback, bounded by stall + re-prime reserve; burst never overflows; excess drains |
| `microphone_consumer_stall_is_absorbed_or_dropped_new_and_drains_back` | stall {4, 8, 16} packets of 480 | 4 packets absorbed with zero xruns; 8 and 16 packets hit drop-new (counted, no reset request); no silent packet; excess drains |

Sustained drift sweep (means over callbacks 1000..3000, native frames):

| ppm | playback mean | microphone mean | playback min/max | microphone min/max | loss |
| --- | --- | --- | --- | --- | --- |
| -2000 | 312.6 | 1120.8 | 0 / 687 | 772 / 1443 | 4 playback xruns, 1 re-prime |
| -1000 | 469.3 | 957.5 | 165 / 788 | 667 / 1237 | none |
| -500 | 550.7 | 876.4 | 275 / 841 | 615 / 1135 | none |
| -200 | 598.8 | 826.4 | 327 / 898 | 588 / 1068 | none |
| 0 | 637.5 | 795.0 | 373 / 919 | 567 / 1022 | none |
| +200 | 664.1 | 763.5 | 407 / 932 | 522 / 1001 | none |
| +500 | 712.6 | 713.6 | 456 / 976 | 459 / 970 | none |
| +1000 | 793.4 | 632.4 | 552 / 1035 | 358 / 917 | none |
| +2000 | 963.2 | 469.6 | 666 / 1250 | 153 / 813 | none within 3000; silent packets appear by 20 000 callbacks |

Both means are strictly monotone in the deficit. Within `|ppm| <= 1000`
nothing is lost. At the correction authority limit the boundary cannot hold
its level: a native clock 2000 ppm slow starves playback (re-prime-paced,
visible within 3000 callbacks), a native clock 2000 ppm fast eventually
silences the microphone (servo-paced, 20 000 callbacks at this geometry).
Both outcomes are counted.

## Observed Characteristics, Not Defects

No boundary defect was found and no production code changed. Three
properties of the current design are now pinned by the models:

1. **Slow proportional servo.** The closed-loop time constant from a level
   disturbance to a settled correction is roughly 2500 callbacks at block
   128 / packet 480 (about 7 s), so the 3000-callback sweep observes a
   transient whose ordering across deficits is monotone rather than settled
   means. The existing re-prime gate exists for this reason; the long-run
   sign of the applied correction is pinned by
   `explicit_content_targets_track_sustained_clock_deficits_in_both_directions`.
2. **Excess drains slowly.** After a catch-up burst or an absorbed consumer
   stall, content above target drains only through the servo, at most
   2000 ppm (about 98 native frames per second). A 1200-frame burst excess
   therefore persists for seconds as added latency. Trimming it instead
   would discard stale-but-in-order audio; that trade-off is a design
   decision, not taken here.
3. **Asymmetric authority-limit failure.** Playback starvation is recovered
   by the re-prime gate; microphone silence under a fast native clock is
   only servo-paced. Neither is reachable under realistic same-host clock
   deficits (`|ppm| << 1000`).

## Verification

Development host, `--locked`, `-j 2`, `--test-threads=2` (user-requested
parallelism limit while recording). All on the base above plus this change.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy -p moiren-windows-audio --all-targets -- -D warnings` | exit 0 |
| `cargo test -p moiren-windows-audio` (lib + 33 integration binaries) | lib 939 passed, 5 ignored, 0 failed; every integration binary 0 failed |
| New model tests | 5 passed in about 8 s |

Miri scope for this crate is `--lib vad::`; the new tests live under
`virtual_owner::` and are not in that scope. `tools/rt-check` shadows
production RT paths, not test modules.

## Limits

- Models drive the boundary from a test thread with a fixed packet cadence.
  They do not model the Engine wake burst, the PCM pump's four slots, kernel
  quota behaviour, driver circuit timing or real device clocks.
- A zero-loss case is only as good as its declared gap and drift bound.
- The S0-S5 native gates (P1, naming propagation, sustained load, calibrated
  physical p95/p99, long soak and music) remain open and are not advanced
  by this record.
