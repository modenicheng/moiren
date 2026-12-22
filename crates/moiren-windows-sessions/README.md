# moiren-windows-sessions

Windows audio session view models for Moiren: the session-mixer row models
(`ApplicationSession`, `EndpointSessions`, `SessionRowKind`), the move/write
protocol types (`MoveStatus`, `MoveFailure`, `SessionWrite`,
`MoveApplication`), executable icon pixels (`ApplicationIcon`,
`read_application_icon`), and the lock-free `ApplicationMeter` reading handle.

This crate holds only the models. The COM session worker that observes
Windows audio sessions, writes per-session volume, moves applications between
render endpoints and runs the per-application process-loopback meters lives in
[`moiren-windows-audio`](../moiren-windows-audio/README.md) (`src/session_mixer/`),
which depends on this crate one-way. The UI imports the row models directly
from here; of these types, `moiren-service` re-exports only the move-result
aliases (`MoveStatus` / `MoveFailure` as `VadApplicationMoveStatus` /
`VadApplicationMoveFailure`), so row-model evolution never touches the
transport crate.

`ApplicationMeter` windows are `frames / NATIVE_SAMPLE_RATE` durations over
the shared 48 kHz native rate from
[`moiren-audio-clock`](../audio/moiren-audio-clock/README.md). Publishing
is single-writer per meter (the capture owner thread); readers never block.

All tests are portable and never open an audio device. Crate guide for
modifiers: [docs/development/crates/moiren-windows-sessions.md](../../docs/development/crates/moiren-windows-sessions.md).
