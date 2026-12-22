# moiren-core

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Editable, transport-neutral `LogicalGraph` plus the control protocol. Non-RT only: no DSP, no buffers, no threads, no platform code. The graph is the single topology truth; ports carry streams rather than channels or audio addresses, and only graph operations may mutate the model.

## Layout

- `src/graph.rs`: `LogicalGraph`, with primitive mutations grouped by responsibility — construction (`create_node`, `create_channel_mapper`), dynamic ports (`add_input_port`/`remove_input_port`), wiring (`connect`, `disconnect`, `remove_node`), node configuration (`set_send_params`, `set_node_channels`), probing (`can_connect`), and graph inspection (`topological_order`, `validate`).
- `src/graph/model.rs`: `NodeKind` (closed enum), `Node`/`Port`/`Edge` with `PortKind`/`ChannelConstraint`, ID newtypes, `SendParams`, `GraphError`, and `port_layout()`.
- `src/graph/edit.rs`: composed non-RT editor commands (for example `connect_to_new_bus_input`) that roll back on failure; IDs stay monotonic even when an edit fails.
- `src/graph/tests.rs` (`#[cfg(test)] mod tests`): unit coverage for the rejections that must leave the graph unchanged — atomic ID exhaustion, connect-rule rejections, the u16 port-index budget, `validate` cycle/layout detection, and `set_node_channels` resizing.
- `src/graph/sidechain_tests.rs` (`#[cfg(test)] mod sidechain_tests`): unit coverage for the sidechain semantics — flex-width sidechain wiring, `sync_plugin_ports` layout edits and their atomicity, and the Plugin structural `validate` contract.
- `src/protocol.rs`: transport-neutral control messages (`ParameterRequest`, `ControlReply`, `PROTOCOL_VERSION`, fixed body sizes). No realtime memory addresses cross IPC.
- `tests/graph.rs`: integration coverage for topology and validation.

## Invariants

- `NodeKind` is closed and matched exhaustively across the workspace. Do not replace it with a runtime registry. The root checklist starts here: update `NodeKind` and `port_layout()`, then follow the engine and app touchpoints in [architecture.md](../architecture.md).
- Fixed port layouts are validated (`GraphError::FixedPortLayout`). Only Bus inputs can be added or removed independently. A Channel Splitter has a fixed input width and one mono output per input channel. Prepared port indices are u16-based, so keep the `MAX_INPUT_PORTS`/`MAX_OUTPUT_PORTS` address-space contract intact.
- Ports carry semantics and width policy: `Main` ports are strictly equal-width end to end, while `Sidechain` ports accept any nonzero upstream width and always sit after the main input. The builtin dynamics kinds (Compressor, Gate, Ducker, Expander and Limiter) declare their sidechain input in `port_layout()` — fixed at index 1, its `nominal` following the channel strip — while `Plugin` nodes carry sidechain ports added or removed only through `sync_plugin_ports`; `set_node_channels` never moves a `Plugin` node's sidechain `nominal` — it is plugin-declared fact.
- `connect` rejects cycles, width/role mismatches, and occupied inputs. Any new validation rule belongs in `validate()` and in `tests/graph.rs`.
- Keep the crate leaf-like: the only dependency is `thiserror`, and it must not pull in engine, platform, or UI crates.

## Verification

```sh
cargo test --locked -p moiren-core
cargo clippy --locked -p moiren-core --all-targets -- -D warnings
```

The crate is `#![forbid(unsafe_code)]`, and `[package.metadata.moiren.ci]` sets `miri = false`, so CI does not run Miri on it; keep the model free of unsafe and platform assumptions.

## Docs

- [design 04 logical graph](../../designs/04-logical-graph.md) for intent; the source is the current contract.
- [Architecture rules](../architecture.md) for the cross-crate node-kind checklist.
