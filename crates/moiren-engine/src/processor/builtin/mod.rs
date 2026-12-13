//! Built-in realtime DSP processors.

/// Dispatch one linked DSP kernel over both transports. Expands to exactly
/// the hand-written match: Separate frames wrap the producer's slot plus a
/// fresh one, in-place frames wrap the storage they replace, and read-only IO
/// is unreachable for a kernel with an output. Monomorphized like any
/// [`crate::buffer::FrameIo`] use — zero dynamic dispatch on the render path.
/// `$name` only labels the validated-input panics.
///
/// Kernels with an optional sidechain feed insert the `with_side` marker
/// after `$name`: both transport branches then take port 1's read-only block
/// (`None` when the feed is unconnected) and pass it to `process_linked` as
/// the first argument after the frames view. The plain form is unchanged.
macro_rules! linked_io {
    ($io:expr, $kernel:expr, $name:literal, with_side $(, $arg:expr)* $(,)?) => {
        match $io {
            crate::buffer::ProcessIo::Separate { inputs, mut outputs } => {
                let side = inputs.get(1);
                $kernel.process_linked(
                    &mut crate::buffer::SeparateFrames::new(
                        inputs.get(0).expect(concat!("validated ", $name, " input")),
                        outputs.get_mut(0).expect(concat!("validated ", $name, " output")),
                    ),
                    side,
                    $($arg,)*
                )
            }
            crate::buffer::ProcessIo::InPlace { inputs, mut pairs, .. } => {
                let side = inputs.get(1);
                $kernel.process_linked(
                    &mut crate::buffer::InPlaceFrames::new(
                        pairs.get_mut(0, 0).expect(concat!("validated ", $name, " pair")),
                    ),
                    side,
                    $($arg,)*
                )
            }
            crate::buffer::ProcessIo::ReadOnly { .. } => {
                unreachable!(concat!($name, " requires an output"))
            }
        }
    };
    ($io:expr, $kernel:expr, $name:literal $(, $arg:expr)* $(,)?) => {
        match $io {
            crate::buffer::ProcessIo::Separate { inputs, mut outputs } => {
                $kernel.process_linked(
                    &mut crate::buffer::SeparateFrames::new(
                        inputs.get(0).expect(concat!("validated ", $name, " input")),
                        outputs.get_mut(0).expect(concat!("validated ", $name, " output")),
                    ),
                    $($arg,)*
                )
            }
            crate::buffer::ProcessIo::InPlace { mut pairs, .. } => $kernel.process_linked(
                &mut crate::buffer::InPlaceFrames::new(
                    pairs.get_mut(0, 0).expect(concat!("validated ", $name, " pair")),
                ),
                $($arg,)*
            ),
            crate::buffer::ProcessIo::ReadOnly { .. } => {
                unreachable!(concat!($name, " requires an output"))
            }
        }
    };
}

mod channel_mapper;
mod channel_splitter;
mod compressor;
mod delay;
mod ducker;
mod dynamics;
mod eq;
mod expander;
mod gain;
mod gate;
mod limiter;
mod pan;
mod passthrough;
// Shared sidechain detector conditioning for the linked dynamics kernels.
pub(crate) mod sidechain;
mod strip;
mod sum;

pub use compressor::{Compressor, CompressorSettings};
pub use delay::{Delay, DelaySettings};
pub use ducker::{Ducker, DuckerSettings};
// The paired dynamics observation topics (design 27, S3a-7a), re-exported so
// the compiler bindings and the host can name them.
pub(crate) use dynamics::PointPublisher;
pub use dynamics::{DynamicsPoint, DynamicsPublishers};
pub use eq::{Eq, EqBand, EqSettings, EqShape, EqSlope};
pub use expander::{Expander, ExpanderSettings};
pub use gain::Gain;
pub use gate::{Gate, GateSettings};
pub use limiter::{Limiter, LimiterSettings};
pub use pan::Pan;
// Flat re-export of the sidechain settings types (R-aq): `CompressorSettings.sidechain`
// is a public field, so its types must be reachable; the frame/conditioner types
// stay crate-internal behind the `pub(crate)` module. `EffectiveSource` joins
// them as the engine's public observed-source payload (design 27, S3a-7a).
pub(crate) use passthrough::PassThrough;
pub use sidechain::{EffectiveSource, SidechainSettings, SidechainSource};
pub(crate) use strip::ChannelStrip;
pub use strip::{ChannelMode, StripConfig};
/// The prepared mixing kernel. Dynamic logical input editing stays in core;
/// runtime inputs are fixed by the prepared IO bindings.
pub use sum::Sum as Bus;

/// Built-in state is fixed-size so `process` never allocates for a new graph
/// channel count. Larger layouts need a processor-specific prepared contract.
pub(crate) const MAX_CHANNELS: usize = 256;
pub use channel_mapper::{ChannelMapper, ChannelMapperSettings};
pub(crate) use channel_splitter::ChannelSplitter;
