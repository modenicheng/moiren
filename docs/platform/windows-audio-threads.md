# Windows audio thread model

This is the canonical map of every OS thread that drives or observes audio in
Moiren, what each may do, and where its authority lives. Per-module realtime
contracts (`asio/callback.rs`, `native.rs`, `bridge.rs` here; `servo.rs` and
`resample.rs` in moiren-audio-clock; `vad/pcm.rs` and `vad/pcm_bridge.rs` in
moiren-vad-protocol; …) stay in their own module headers;
this page links them instead of restating them. The workspace rules they all
implement are in `docs/development/architecture.md`: prepare graphs, buffers and
signal bindings off the audio thread; realtime processing must avoid heap
allocation/deallocation and blocking; reclaim retired plans on the control side.

Thread names below are the literal `thread::Builder` names — they appear in
debuggers and ETW traces.

## Realtime audio threads

These are the only threads that touch native audio streams while a graph is
active. Each registers in the MMCSS `Audio` class for its lifetime
(`win32_raii::Mmcss`; registration failure is non-fatal and only costs
scheduling priority). Inside the active phase — after native start, before
stop — the rules for all of them are: no heap allocation or deallocation, no
locks or blocking calls other than the single documented wait, no COM/registry
work beyond buffer IO, no logging. Startup and teardown (negotiation, buffer
allocation, stream start/stop, diagnostics) run outside that phase on the same
thread and may allocate.

**Unproven invariant — fault paths (audit X11).** The zero-allocation
guarantee is proven for *normal* paths only (rt-check allocator
instrumentation). Fault and early-return branches on audio threads — the
error-string construction behind `bridge.rs::unsupported` and the render
failure mapping in `Pump::cycle`, plus post-start `log::debug!` sites in
`engine_backend/owner.rs` — may allocate and may log. They stay for their
diagnostic value: when they run, the stream is already dying. Reviews must
not cite fault paths as proven allocation-free; the code sites carry the
same marker comment.

| Thread | Spawned in | Responsibility |
|---|---|---|
| `moiren-professional-master` | `engine_backend/owner.rs` `start_worker` | Master native owner (WASAPI shared/exclusive or ASIO). Runs `Pump::cycle` — bridge ring refill, SRC, follower servo — and **`Engine::render` on this thread**; then `stream.wait`, the loop's only blocking call. |
| `moiren-professional-device` | `engine_backend/owner.rs` `start_worker` | Additional non-master native owners. Same loop, never borrows `Engine`: the follower pump renders silence resampled and servo-paced to the device rate. |
| `moiren-professional-fallback` | `engine_backend/owner/fallback.rs` | Prepared QPC standby. On confirmed master loss it takes the existing `Engine` before the native thread releases the driver. It advances the same timeline using preallocated bindings and an interruptible timer. |
| ASIO driver callback thread | the third-party ASIO driver | Not created by Moiren. The code that runs on it is `asio/callback.rs`. |
| `moiren-virtual-owner` | `virtual_owner/owner.rs` | Virtual transport owner for software-only graphs. Paces `Engine::render` against the virtual realtime clock (`virtual_owner/pacer.rs`, high-resolution waitable timer). |
| `moiren-vad-pcm` | `vad/provider.rs` `VadSession::spawn` | One worker per VAD device session. Overlapped PCM IO against the VAD driver plus fixed-size PCM conversion; feeds the RT boundary objects. |
| `moiren-shared-capture` | `capture/wasapi.rs` `start_owner` | Standalone WASAPI shared capture session worker: the CLI capture path and process-loopback capture (the `ProcessOwner` auxiliary in `engine_backend.rs`). Publishes clock-stamped frames to consumers. |

USB/IP virtual playback is not an Engine audio thread. The third-party
`usbip-client` thread receives URBs and publishes PCM to a bounded carrier;
it may allocate or lock for protocol processing. CLI and PnP work stay on
control workers. The Engine only reads the existing RT-safe virtual boundary.
The `usbip-iso` and `usbip-client` threads register with MMCSS `Audio` inside
the patched `usbip-audio` (fork rev in the crate manifest), falling back to a
raised thread priority when MMCSS is unavailable; the host cannot register
another thread. See [design 26](../designs/26-usbip-transport-scheduling.md).

Notes per thread:

- **Master owner.** The master borrows `Engine` from `EngineSlot` for the
  active phase and returns it through a control-only handoff before any
  worker-local drop — the unwind boundary documented at the top of
  `engine_backend/owner.rs`. `NativeStream` (`native.rs`) has no `Send` bound:
  COM/driver objects stay on their opening thread, `wait` is the sole blocking
  operation, and transfers never wait for queue space. WASAPI shared mode is
  event-driven — `WasapiStream::wait` blocks on the audio engine's buffer
  event, then `read`/`write` drain or fill one period (`wasapi.rs`); the
  Windows audio engine owns the actual device interrupt, and our deadline is
  the negotiated period. Exclusive mode and ASIO pace device buffers directly
  from this thread.
- **ASIO callback.** The strictest rules in the crate live in the
  `asio/callback.rs` header: no driver calls, allocation, locks, conversion or
  reclamation on callbacks; SPSC rings in and out; a hand-declared `SetEvent`
  (avoiding `windows::core::Result` construction, which can allocate) wakes
  the owner; a global reader barrier closes the load/retire use-after-free
  race. `asio_rt_tests.rs` pins the zero-allocation behaviour (see
  "Shadow-compiled tests" below).
- **VAD PCM worker.** `vad/pcm.rs` (moiren-vad-protocol): "Direct IO belongs to
  a PCM owner thread, never Engine render." `vad/pcm_bridge.rs`: "Fixed-size
  PCM conversion stays on transport workers, never Engine render." The worker writes into the
  virtual boundary (`virtual_owner/boundary.rs`) that Engine render reads.
- **Shared capture.** Mmcss registration in `capture/wasapi/stream.rs`.
  Capture older than its deadline is discarded rather than burst-played
  (`bridge.rs` backlog policy), so a stalled worker degrades position, never
  the render schedule.

## Control, preparation and observation threads

These threads never touch an active native stream. All allocation,
negotiation, compilation and reclamation is theirs.

| Thread | Spawned in | Responsibility |
|---|---|---|
| `moiren-host-control` | `moiren-engine` `host/supervisor.rs` | Supervisor state machine: sequences preparation, activation and retirement; polls `EngineBackend::poll_resource`; drains the engine signal bus (`signals.pump()`); publishes host snapshots. |
| `moiren-host-prepare` | `moiren-engine` `host/preparation.rs` | Compiles graphs and runs backend prepare — negotiation, buffer allocation, signal-binding setup. Everything `AGENTS.md` requires to stay off the audio thread happens here. |
| `moiren-host-cleanup` | `moiren-engine` `host/retirement.rs` | Reclaims retired plans (drops processors, engines and streams) so RT threads never deallocate. |
| `moiren-vad-boundary` | `engine_backend/virtual_io.rs` | One worker per bound VAD. Prepares, activates, retries and drains PCM independently of the clock owner. Reclaims carriers returned by render through a bounded SPSC queue. |
| `moiren-session-mixer` | `session_mixer.rs` | COM MTA worker for sessions on admitted virtual playback devices. Enumerates sessions, writes per-session volumes and per-application output preferences, and reconciles observed moves. Admits process loopbacks for visible application meters. |
| `moiren-app-meter` | `session_mixer/meters.rs` | One ordinary control worker per admitted process. Owns that process's loopback capture, a private 4096-frame (32 KiB) stereo PCM staging area and Peak/RMS/Clip calculation. Every native packet publishes one window whose duration is its frame count over 48 kHz — no cross-packet state, so nothing resets and no sample is dropped; an oversized packet keeps its newest 4096 frames. It does not route audio into the engine; the control side only reads the latest window and judges staleness itself (100 ms). Both threads live in this crate; the row models and the lock-free `ApplicationMeter` reading handle they fill live in [moiren-windows-sessions](../development/crates/moiren-windows-sessions.md). |
| `app-service` | `moiren-app` `service/mod.rs` | Application service loop: dispatches requests, runs the managed driver's poll (which reads `EngineObserver` and drives `MeterBridge` levels and `SpectrumAnalysis`), drains the app-side signal bus (`pump_if_due`), publishes snapshots to the UI mailbox, parks with bounded timeouts. |
| `app-prepare` / `app-cleanup` | `moiren-app` `service/jobs.rs` | Single-slot job lanes for catalog and service jobs. |
| `app-plugin-scan` | `moiren-app` `service/jobs.rs` | Single-flight plugin discovery and probe coordination, started at desktop launch and reused for manual scans. Plugin binaries load in a child process. |
| `moiren-asio-capabilities` | `asio/capabilities.rs`, one per query | Dedicated COM owner thread that initializes, queries and releases a registered ASIO driver for capability enumeration. Never sets a rate, creates buffers, starts IO or publishes callbacks. |

Not threads, despite the names: `MeterBridge` and `SpectrumAnalysis`
(`moiren-app` `service/managed/meters.rs`) are polled state machines that run
**on the `app-service` thread**; `MeterPollingTimer` (`moiren-engine`
`meter/polling.rs`) is a control-side `timeBeginPeriod(1)` request — raised
and released from control threads only, never the audio thread.

Probe-only threads (the `probe-tools` feature, example binaries only):
`physical.rs` and `exclusive_probe/render.rs` spawn Mmcss-registered workers
for the opt-in probes. They are excluded from library builds by the feature
gates in `lib.rs` and carry no production obligations.

## Crossing points — what runs inside `Engine::render`

`Engine::render` executes on whichever realtime owner is the master: the
professional master owner (graphs with physical or process IO) or the virtual
owner (software-only graphs). Everything it calls inherits that thread's
rules:

- `bridge.rs` — `RingSource`/`RingSink`/`Tone`/`ProcessSource`/
  `CaptureWriteClock` move complete stereo frames across bounded SPSC rings
  with QPC feed-forward; allocation and backlog reclamation stay on the
  control side of the ring.
- `resample.rs` / `servo.rs` — pure kernels: no allocation, trigonometry or
  reclamation while moving samples.
- `virtual_owner/boundary.rs` — RT sources/sinks consumed by render, fed by
  the VAD PCM worker and virtual sessions.
- Signal publication — `SignalLevelMeter` (`moiren-engine` `meter/signal.rs`)
  is a graph processor and publishes Latest/Stream blocks during render.
  Publishing is wait-free: a full topic drops and counts
  (`moiren-signal` `transport`), it never blocks or wakes the RT thread. The
  bus is drained only by control threads (`signals.pump()` /
  `pump_if_due`), so no publication-side wakeup ever originates on a realtime
  thread.

## Teardown and open bounds (issue #105)

Every blocking wait on a control-side teardown or open path is bounded, and
the bounds are layered:

- **Open handshake, per native device group** — 10 s (`OPEN_DEADLINE`,
  `engine_backend.rs`): a wedged open degrades to a null stream. A returned
  native Start rejection also degrades the stream and, for the master,
  activates the standby clock. The open deadline does not cover a driver
  that never returns from Start.
- **Teardown, per resource** — 2 s (`NATIVE_TEARDOWN_DEADLINE`, `lib.rs`):
  bounds one worker join, one auxiliary join, one capture-session drop join,
  and the ASIO detach reader barrier. A resource that misses its deadline is
  abandoned (fenced + detached); its late tail unwinds on its own thread.
- **Teardown, whole professional transport** — 4 × the per-resource deadline
  (`teardown_budget`, `engine_backend/owner.rs`): one budget shared across
  the serial worker and auxiliary joins, so many simultaneously wedged
  drivers stretch Stop and app exit to the budget, not to
  groups × per-resource deadline. Slow-but-alive teardowns finishing inside
  their own deadlines never reach it.

- **Open, process loopback** — the capture worker's startup handshake
  (loopback activation, `Initialize`, `SetEventHandle`) is bounded at 10 s
  (`STARTUP_HANDSHAKE_DEADLINE`, `capture/wasapi.rs`), equal to the native
  open bound; a wedged loopback open degrades to a preparation error instead
  of freezing `moiren-host-prepare`.
- **VAD boundaries** — native preparation begins only after the binding first
  renders. A retry does not wait on the Engine or switch its clock. The
  provider bounds individual control operations; stopping or retiring a VAD
  binding still waits for its native drain on the non-RT cleanup path.

The abandonment semantics are uniform: bounded detection, unbounded
recovery on the detached thread. What is knowingly not covered by an open
deadline is recorded in the code where the gap lives.

## Shadow-compiled tests

`src/asio_rt_tests.rs` and `src/engine_backend/recovery_host_tests.rs` are not
part of any `moiren-windows-audio` build target. They are compiled and run
exclusively by the rt-check allocation harness
(`tools/rt-check/tests/professional_rt.rs` mounts them with `#[path]`), which
also shadow-compiles the owner and bridge modules above to assert their
private realtime paths allocate nothing. Run them with:

```sh
cargo test --locked --manifest-path tools/rt-check/Cargo.toml
```
