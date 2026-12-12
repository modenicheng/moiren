//! Control-side ABI v2 contract and bounded PCM bridging for the Moiren VAD
//! driver. The wire format, slot bookkeeping and the f32 engine bridges are
//! portable; the control client, discovery and direct PCM IO owner are
//! cfg(windows) and drive real kernel handles.
//!
//! Discovery, lifecycle, PCM IO, polling and cancellation drains belong on
//! control/IO owner threads; the PCM helpers never perform IO on Engine
//! render. The kernel header `driver/vad/include/moiren_vad.h` is the wire
//! contract's canonical owner and is parsed by the `abi_conformance` tests.
//!
//! The `vad` module keeps the module paths the mirrors and CI filters pin
//! (`vad::pcm`), and the owner crate re-exports its public items.
pub mod vad;
