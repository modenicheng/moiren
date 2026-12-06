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
must be bounded and nonblocking. Cancellation wakes native work;
`stop_and_join` returns Engine even on failure, after all callbacks have stopped.
COM objects stay on their native owner threads.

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

The host prepares Input/Output, Gain, stereo Balance/Mono/Swap, Bus, Compressor,
EQ, Gate, Limiter, Delay, ChannelMapper, ChannelSplitter, Recorder, Meter and
SpectrumAnalyzer. DSP and graph compilation support both f32 and f64; native Windows IO
has its own narrower format contract.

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

`EngineObserver` exposes managed Meter/Recorder readers and typed level/spectrum
subscriptions. Reader handles do not keep the host alive, and owner generations
prevent an old handle from controlling a replacement owner's recorder. Recorder
audio passes through a bounded SPSC queue; file writing and WAV finalization stay
off RT. All observer and DSP storage is prepared before rendering.

`ManagedRecorderReader::record_wav(path, processing_rate)` leases the only queue
consumer to a dedicated file worker. `RecordingSession::status` reports written
and dropped frames, lifecycle and IO errors. `stop` requests shutdown;
`finish` waits for an in-flight audio block, drains the tail and finalizes the
IEEE-f32 WAV. Drop also stops and joins, but use `finish` to observe errors.
While leased, raw reader operations and additional recording claims cannot
consume the queue. Compatible graph updates retain the session; removing or
reconfiguring its Recorder, replacing the owner or closing the host revokes it
and automatically finalizes the old file without keeping audio alive. A slow
destination can cause whole-block queue drops and delay joining its file worker;
host shutdown does not join that worker. WAV remains limited to RIFF's 32-bit
lengths. Custom seekable writers use `record_with_writer`; low-level readers
offer the same worker API by consuming their reader.

EQ supports up to 24 independently configurable bands with stable IDs.
Limiter measures sample peaks without lookahead or
oversampling. Meter reports Sample Peak/RMS, not LUFS or True Peak. See
[verification](../../docs/development/verification.md) for current test gates
and [backend acceptance](../../docs/validation/backend-nodes.md) for the historical record.

`EngineObserver::gain_reduction_sources` exposes passive topics for confirmed
Compressor and Limiter nodes. Subscribers receive fresh, positive dB attenuation
from the end of each processed block. Compressor reports its smoothed wet-path
reduction before makeup gain and wet/dry mixing. Limiter reports its applied
gain after input trim and release smoothing. A reading of `0.0` means unity
dynamics gain. Publication runs only while subscribed.
