# Moiren managed engine

`host::EngineHost` is the non-RT lifecycle owner for an `EngineProject`. Opening a
host automatically prepares and starts the project when output resources are
available. Clients submit edits and parameters; they do not compile, publish,
restart, retire plans or join device workers.

```rust,ignore
let host = EngineHost::<f32>::open(config, project, backend)?;
let control = host.control();
let observer = host.observer();
let edit = control.edit(|project| {
    project.processing.audio_byte_budget = 8 * 1024 * 1024;
    Ok(())
})?;
let outcome = edit.wait(timeout);
let snapshot = observer.snapshot();
```

The complete portable example applies a parameter, inserts a Gain node, verifies
the changed samples and automatically reclaims its runtime on scope exit:

```text
cargo run --locked -p moiren-engine --example managed_graph
```

## Ownership and updates

- The project contains the real `LogicalGraph`, node configuration, desired
  parameters and bounded processing configuration. `EngineControl::edit`
  validates and commits the complete transaction on the control worker.
- `EngineControl::parameter` uses stable node, edge and channel-strip identities. Its receipt reports
  application or rejection; graph activation does not acknowledge separate
  parameter commands that have not yet applied.
- Graph revision, plan revision, owner generation, resource generation and epoch
  have separate identities. Activation requires backend/RT confirmation.
  Superseded versions cannot overwrite the current project.
- Compatible edits transfer live IO endpoints and retain DSP state, node/send
  ramps and signal bindings at the block boundary. RT transfer performs no heap
  allocation or destruction. Preparation and reclamation have separate lanes.
- Missing resources retain the desired project. Events carry their observed IO
  configuration, so an old device cannot block a new selection on the same node.
  Static preparation failures retain the valid active plan without a retry loop.
- Incompatible transport changes automatically reclaim the old owner and create
  a replacement with a new epoch. Old-epoch automation is not migrated.

Release `EngineHost` off RT. Control/observation handles and signal subscriptions
do not keep audio alive. Drop waits for shutdown; if released inside its own
finite edit callback, the coordinator closes after the callback returns without
self-join. `Closed` retains `fault` and `cleanup_error` diagnostics.

## Backend contract

`EngineBackend` prepares IO bindings/observers and a waiting transport without
compiling the graph. Update preparation leaves reused IO nodes unbound and keeps
the compatible transport. The host owns compilation, parameter routing and
automatic signal-host attachment.

`PreparedTransport::attach` gives Engine to a waiting owner. It must not start
audio. The coordinator calls `BackendOwner::activate` after validating current
project/resource/owner identity and shutdown eligibility. Status/timeline queries
must be bounded and nonblocking. Cancellation wakes native work.
`stop_and_join` is bounded and non-RT: it returns the `Engine` on native errors
once teardown finishes, but after its teardown deadline a wedged owner may
return `OwnerReturn::engine = None`; that abandoned owner drops the runtime when
its driver call finally returns. COM objects stay on their native owner threads.

The Windows implementation is
`moiren-windows-audio::engine_backend::WindowsBackend`, with no app dependency.

## Low-level execution

`runtime::Engine`, `compiler::compile` and explicit plan ports remain available
for offline execution and special integrations. `compile_update` uses metadata
reservations instead of duplicating SPSC endpoints; `compile_update_with_reuse`
also retains stable send state. `require_sink_reuse` protects a fixed output
consumer. Unbound, retired or incorrectly based candidates cannot activate.
Failed reuse terminalizes accepted candidate controls before destroying the
unrendered preparation. Stopped pending plans return through `take_pending_plan`
for non-RT retirement.

Portable host/runtime tests cover startup/shutdown, transactions, coalescing,
stale work, confirmation, parameters, resource recovery, signals, non-RT
destruction and allocation tracking. Native hardware checks are separate ignored
windows-audio tests with zero output gain.

## Builtin nodes

The host prepares Input/Output, Gain, Pan (stereo Balance/Mono/Swap), Bus, Compressor,
EQ, Gate, Expander, Ducker, Limiter, Delay, ChannelMapper, ChannelSplitter, Recorder, MediaPlaylist,
Meter and SpectrumAnalyzer. DSP and graph compilation support both f32 and f64;
native Windows IO has its own narrower format contract.

EQ runs an ordered cascade of up to 24 bands. Band IDs `0..24` are stable across edits. Each band has one frequency,
gain, and Q parameter, including disabled bands. The frequency domain is
20 Hz to 20 kHz, gain is -24 dB to +24 dB, and Q is 0.1 to 20. A cut defaults
to its Butterworth response at Q=1. For 12 dB/octave and steeper cuts, Q scales
the highest-Q section. A 6 dB/octave cut is first-order.
`EqSettings::magnitude_db` uses the same coefficient design as rendering at
the supplied sample rate. Settings serialize as `bands`.
Changing ordered band IDs, shapes, enable states, or cut slopes requires a
fresh kernel. Compatible plan transfers retain filter history and live ramps.

`ChannelSplitter` takes one multichannel input and exposes one mono output per
input channel, in channel order. Each output has its own graph port and can be
wired, fanned out or left disconnected independently. The prepared kernel
copies planar samples without mixing, resampling or allocating on the audio
thread. `ChannelMapper` instead maps or mixes channels within one output stream.

The Compressor, Gate and Limiter processors share one sidechain detector front
end (design 27 §4.4); Expander reuses Gate's detector. The detector source is a three-state parameter: Auto
follows a connected detection feed, Internal forces the main input, and
External forces the feed, reading silence while it is absent. The feed enters
through the processor's optional sidechain input, and any non-zero width is
adapted to the detection width. The builtin Compressor, Gate, Expander and Limiter nodes
declare that feed as a second input port of kind `Sidechain` in the graph
layout; its width follows the connected source, and an unwired port is an
absent feed (`tests/compiler/dynamics_sidechain.rs`). Sidechain HPF and LPF
ride the EQ kernel's 12 dB/oct Butterworth cut shapes over the 20 Hz to
20 kHz domain (defaults 80 Hz and 12 kHz); a disabled filter is a bit-exact
pass-through. Audition crossfades the output toward the conditioned detection
signal over 5 ms.
Stereo link blends between fully linked detection (1, the default) and
per-channel detection (0). With default parameters Compressor, Gate and Limiter render
bit-identical to their frozen pre-sidechain references
(`compressor_golden_matches_the_frozen_pre_sidechain_kernel` and its Gate and
Limiter twins), and the documented render surface — default automation, wired
feeds, link switches and the gate expander/duck paths — moves no heap
(`tests/runtime/sidechain_alloc.rs`). Gate adds ratio, knee and duck: ratio
100 with knee 0 is the original hard gate, lower ratios turn it into a
downward expander, and duck attenuates while the detector is open instead of
while it is closed. The sidechain schema appends seven parameters after each
processor's existing ids, so Compressor now carries 17 parameters (ids 0-16),
Gate 15 (ids 0-14) and Limiter 10 (ids 0-9). Processor-level entry tests live
in `src/processor/tests/` (`sidechain.rs`, `compressor_sidechain.rs`,
`gate_sidechain.rs`, `limiter_sidechain.rs`, `golden.rs`).

Ducker shares the same sidechain port, conditioning, link and audition controls,
but accepts only External detection. An absent feed or bypass passes the main
signal unchanged, even during audition. At the threshold (default -32 dBFS),
its attenuation ramps linearly in dB to a fixed depth (12 dB over 20 ms by
default), independent of overshoot. After the peak falls below threshold minus
hysteresis (3 dB), the trigger stays active for the hold time (250 ms) before
releasing (500 ms for a full-depth return). Retriggering reverses the ramp
without resetting it. These 14 parameters (ids 0-13) do not alter Gate's Duck mode.

`EngineObserver` exposes managed Meter/Recorder readers and typed level/spectrum
subscriptions. Reader handles do not keep the host alive, and owner generations
prevent an old handle from controlling a replacement owner's recorder. Recorder
audio passes through a bounded SPSC queue; file writing and WAV finalization stay
off RT. All observer and DSP storage is prepared before rendering.

`ManagedRecorderReader` leases the only queue consumer to a recording worker
through `claim_lease()` (or hands the raw reader to a rebindable session with
`claim_reader()`); the worker session and the format sinks (IEEE-f32 WAV,
MP3, FLAC) live in the `moiren-recorder` crate. Its `RecordingSession::status`
reports written and dropped frames, lifecycle and IO errors. `stop` requests
shutdown; `finish` waits for an in-flight audio block, drains the tail and
finalizes the file. Drop also stops and joins, but use `finish` to observe errors.
While leased, raw reader operations and additional recording claims cannot
consume the queue. Compatible graph updates retain the session; removing or
reconfiguring its Recorder, replacing the owner or closing the host revokes it
and automatically finalizes the old file without keeping audio alive. A slow
destination can cause whole-block queue drops and delay joining its file worker;
host shutdown does not join that worker. WAV remains limited to RIFF's 32-bit
lengths. Custom destinations and the plain-reader entry points are traits on
the recorder crate (`moiren_recorder::ManagedRecording`,
`moiren_recorder::PlainRecording`).

EQ supports up to 24 independently configurable bands with stable IDs.
Limiter measures sample peaks without lookahead or
oversampling. Meter reports Sample Peak/RMS, not LUFS or True Peak. See
[verification](../../docs/development/verification.md) for current test gates
and [backend acceptance](../../docs/validation/backend-nodes.md) for the historical record.

`EngineObserver::gain_reduction_sources` exposes passive topics for confirmed
Compressor, Gate, Expander, Ducker and Limiter nodes. Subscribers receive fresh, positive dB attenuation
from the end of each processed block. Compressor reports its smoothed wet-path
reduction before makeup gain and wet/dry mixing. Gate reports the attenuation
of its applied gate gain. Limiter reports its applied gain after input trim and
release smoothing. A reading of `0.0` means unity dynamics gain. Publication
runs only while subscribed. Every confirmed dynamics node also carries a second
passive topic, the effective detector source, exposed through
`EngineObserver::effective_sources()`. The host prepares the pair together.
Ducker reports the largest applied attenuation across channels and has a third
binding: `ManagedReductionSource::subscribe_detector_level()` reads the block
peak after detector conditioning (linear amplitude). Each topic publishes only
while subscribed and subscribes independently through its own exit.

`ManagedReductionSource::subscribe_work_point()` independently observes the
strongest conditioned detector sample of each block together with its own
channel's attenuation and wet trims **at that sample**. Gate and Expander
use the detector envelope that drives the threshold. The level is referred
to the pre-trim input axis, not the main signal when externally keyed. An
empty point clears the marker on silence, missing external input or Ducker
bypass. The existing block-end reduction and Ducker peak meters are unchanged.
