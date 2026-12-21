# moiren-media

Crate-local entry. Repository rules live in the development docs:

- [Top-level rules](../../../AGENTS.md)
- [Development index](../../../docs/development/README.md)
- [Crate guide](../../../docs/development/crates/moiren-media.md)

Read the crate guide before editing. Summary: control-side playback pipeline (probe, decode, resample, channel mix, per-track analysis and the session worker) over the engine's media endpoints; decode and file IO never run on RT.
