# Historical backend acceptance snapshot (2026-10-17)

This is the historical record of the backend node delivery on the
`feat/backend-complete-local` integration branch (2026-10-17). It is not a
current capability boundary: Rack, part of that delivery, has since been
removed without project migration, and node ports, parameters and ownership
have changed since (sidechain inputs and parameters, the 24-band EQ, the
Recorder moving to `moiren-recorder`, and additional nodes). The single current
capability list and contracts are the
[engine guide's Builtin nodes](../../crates/moiren-engine/README.md#builtin-nodes).
The later ASIO delivery is recorded separately in
[ASIO v1 acceptance](asio-v1.md).

The original snapshot described the backend node implementation on that
integration branch; UI editing and new frontend bindings were outside the
change. Its per-node capability table and remaining-work roadmap are retired
and not reproduced here.

## Principles still worth keeping

- LogicalGraph remains editable control data; prepared buffers, kernels and
  signal permissions belong to an execution plan.
- Meter, Recorder and SpectrumAnalyzer use independent read-only observers and
  preserve audio through the graph. A pass-through boundary alone is
  insufficient: the compiler requires their real observer bindings.
- Meter/Recorder readers are managed by the host. Retained handles do not keep
  audio alive; generation fencing prevents access to a replacement owner.
- Runtime tests track allocation, reallocation and deallocation during rendering
  and plan transfer. Preparation, rejected candidates, retired state and file
  IO are reclaimed on the control side.
- Structural edits can replace prepared parameter values while retaining kernel
  history. Newer live intent invalidates a preparing or published initial
  override so a running ramp remains authoritative, and stale candidate
  rejection does not block replacement preparation.
- Signal shape updates need enough topic and memory capacity for both active and
  candidate shapes. Subsequent preparation waits for cleanup to make capacity
  available. Existing subscriptions to an old shape close after retirement;
  consumers subscribe again to receive the new shape.

## Managed recording files (as of this snapshot)

The managed Recorder reader leased its sole SPSC consumer to a WAV worker. The
claim happened before opening a path, so a busy or stale handle could not
truncate another recording's destination. Writer creation and file IO held no
host directory or reader slot lock. An unrelated compatible edit retained the
lease; Recorder replacement/removal or owner shutdown revoked it. A revoked
worker stopped capture, waited for any accepted in-flight block, drained and
finalized independently of host shutdown. Reader ownership returned only to
the same endpoint, not to a replacement queue with the same node ID.

`RecordingSession::stop` requested shutdown; `finish` joined and reported final
written-frame counts, transport statistics and IO/finalization errors. Status
exposed progress and terminal errors; terminal publication followed reader
lease release. Dropping a session also stopped and joined, but did not report
errors. The graph's processing sample rate had to be passed to the writer, not
the physical device mix rate; buffered frames predating the file claim were
included. Slow storage still caused bounded whole-block drops, reported by the
Recorder counters, and could delay file-worker shutdown without blocking audio
or the host's coordinator. Recording session operations belonged off RT. The
recording worker and format sinks now live in `moiren-recorder`.

## Verification (2026-10-17)

Local verification passed formatting, all-target workspace checking and strict
all-target workspace Clippy. The final workspace rerun passed 952 tests, with
three hardware tests ignored and three long clock tests filtered; those three
tests had passed earlier in the same run, and no Windows clock algorithm
changed afterward. This rerun included managed recording and Windows
format/period admission changes. The final engine suites included 111 library
tests, 40 compiler tests, 74 host tests and 60 runtime tests.

Render allocation regressions checked allocation, reallocation and deallocation
separately. No hardware tests ran in this delivery; hardware tests remain
separate and ignored. The recording regressions covered an explicitly gated
in-flight block, data and finalization failures, source revocation, exclusive
claims, file completion and host shutdown while a writer was blocked. Two
real-filesystem host tests were ignored under Miri isolation; the in-memory
concurrency tests remained enabled. Miri itself was not executed locally for
this increment. A successful portable suite does not qualify a specific audio
device, latency profile or driver for continuous realtime use.
