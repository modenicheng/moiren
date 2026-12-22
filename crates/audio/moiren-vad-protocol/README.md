# moiren-vad-protocol

Control-side ABI v2 contract and bounded PCM bridging for the Moiren VAD
driver: the wire protocol with its driver-header conformance tests, fixed-slot
PCM bookkeeping, the f32 engine bridges, and — under `cfg(windows)` — the
discovery, control client and direct PCM IO owner. `moiren-windows-audio::vad`
re-exports only a narrow facade of protocol items; protocol-only types,
constants and helpers import directly from this crate. The provider/lifecycle
adapter stays in the owner crate next to the virtual-owner boundary.

The contract — role, invariants, editing rules, and verification boundaries —
lives in the crate guide:
[docs/development/crates/moiren-vad-protocol.md](../../../docs/development/crates/moiren-vad-protocol.md).
That guide is the single source of truth for this crate; do not restate it here.
