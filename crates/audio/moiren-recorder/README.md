# moiren-recorder

Control-side recording pipeline over the engine's recorder endpoints: format
sinks (IEEE-f32 WAV, feature-gated MP3 over LAME and FLAC over flacenc), the
dedicated `"moiren-recording"` worker session with rebindable reader swaps,
and the recording entry points for plain queue readers and for managed
`EngineHost` reader handles. The engine keeps the bounded SPSC queue and its
audio-thread observer (`moiren_engine::recorder`); this crate owns everything
that happens after a reader leaves the queue.

The contract — role, invariants, editing rules, and verification boundaries —
lives in the crate guide:
[docs/development/crates/moiren-recorder.md](../../../docs/development/crates/moiren-recorder.md).
That guide is the single source of truth for this crate; do not restate it here.
