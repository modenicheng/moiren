//! Control-side snapshots of the period rules for a specific native stream.

use moiren_engine::{
    audio_config::validate_stream_buffer,
    host::{BackendError, UnsupportedKind},
    node::DeviceOptions,
};

/// Native bounds and granularity for one queried configuration, independent
/// of the application's explicit buffer limits. Not an open/start result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferSupport {
    min: u32,
    max: Option<u32>,
    rule: Rule,
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Multiple {
        step: u32,
        base: u32,
    },
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    Doubling,
    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    Fixed(u32),
    ExclusiveMinimum,
}

impl BufferSupport {
    /// The reported native lower bound, before host filtering.
    pub const fn min_frames(self) -> u32 {
        self.min
    }

    /// The reported native upper bound. Exclusive has no queryable maximum.
    pub const fn max_frames(self) -> Option<u32> {
        self.max
    }

    /// Check the host's explicit request limits and all known native rules.
    /// For Exclusive this checks only the known minimum, not actual alignment
    /// or the driver's maximum. Initialization may still reject the request.
    pub fn supports(self, frames: u32) -> bool {
        validate_stream_buffer(frames).is_ok() && self.supports_native(frames)
    }

    pub(crate) fn supports_native(self, frames: u32) -> bool {
        if frames < self.min || self.max.is_some_and(|max| frames > max) {
            return false;
        }
        match self.rule {
            Rule::Multiple { step, base } => (frames - base).is_multiple_of(step),
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            Rule::Doubling => {
                frames.is_multiple_of(self.min) && (frames / self.min).is_power_of_two()
            }
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            Rule::Fixed(preferred) => frames == preferred,
            Rule::ExclusiveMinimum => true,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn shared(min: u32, max: u32, fundamental: u32) -> Option<Self> {
        (min > 0 && max >= min && fundamental > 0).then_some(Self {
            min,
            max: Some(max),
            rule: Rule::Multiple {
                step: fundamental,
                base: 0,
            },
        })
    }

    #[cfg(any(windows, test))]
    pub(crate) fn exclusive(min: u32) -> Self {
        Self {
            min,
            max: None,
            rule: Rule::ExclusiveMinimum,
        }
    }

    #[cfg(any(all(windows, target_pointer_width = "64"), test))]
    pub(crate) fn asio(min: u32, max: u32, preferred: u32, granularity: i32) -> Option<Self> {
        if min == 0 || max < min {
            return None;
        }
        let rule = match granularity {
            -1 => Rule::Doubling,
            // Some drivers report zero even with a variable range. Admit
            // only the explicitly reported preferred value for those drivers.
            0 if (min..=max).contains(&preferred) => Rule::Fixed(preferred),
            step if step > 0 => Rule::Multiple {
                step: step as u32,
                base: min,
            },
            _ => return None,
        };
        Some(Self {
            min,
            max: Some(max),
            rule,
        })
    }
}

/// Query on a non-realtime worker for an exact endpoint (WASAPI) or driver
/// CLSID (ASIO). The caller resolves `options.hardware_sample_rate` first.
/// `period_frames` and `clock_role` do not affect the query. No stream is
/// initialized or started. ASIO driver activation/init and native calls can
/// block; this synchronous API does not impose a deadline.
///
/// Errors include unavailable capabilities: e.g. Shared compatibility mode
/// cannot promise an exact engine period, and an ASIO driver at another rate
/// cannot be queried without changing that rate. A Shared engine period can
/// still be locked at initialization. An Exclusive result only reports the
/// device minimum, not a guarantee of admissibility.
pub fn query_buffer_support(
    endpoint: &str,
    input: bool,
    options: DeviceOptions,
) -> Result<BufferSupport, BackendError> {
    let sample_rate = options
        .hardware_sample_rate
        .ok_or_else(|| BackendError::Unsupported {
            kind: UnsupportedKind::InvalidRequest,
            detail: "buffer capabilities require a resolved hardware sample rate".into(),
        })?;

    #[cfg(windows)]
    {
        use moiren_engine::audio_config::AudioBackend;
        match options.backend {
            AudioBackend::Wasapi => {
                crate::wasapi::query_buffer_support(endpoint, input, sample_rate, options)
            }
            AudioBackend::Asio => {
                #[cfg(target_pointer_width = "64")]
                {
                    crate::asio::query_buffer_support(endpoint, input, sample_rate)
                }
                #[cfg(not(target_pointer_width = "64"))]
                {
                    Err(BackendError::Unsupported {
                        kind: UnsupportedKind::PlatformLimit,
                        detail: "direct ASIO requires a 64-bit Windows process and driver".into(),
                    })
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (endpoint, input, sample_rate);
        Err(BackendError::Unsupported {
            kind: UnsupportedKind::PlatformLimit,
            detail: "native buffer capabilities require Windows".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_period_checks_fundamental_period_and_preserves_native_maximum() {
        let support = BufferSupport::shared(45, 8190, 15).unwrap();
        assert_eq!(support.min_frames(), 45);
        assert_eq!(support.max_frames(), Some(8190));
        assert!(support.supports(60));
        assert!(support.supports(480));
        assert!(!support.supports(45));
        assert!(!support.supports(64));
        assert!(!support.supports(4140));
        assert!(BufferSupport::shared(45, 8190, 0).is_none());
    }

    #[test]
    fn asio_preserves_reported_bounds_but_filters_steps_and_host_limits() {
        let stepped = BufferSupport::asio(96, 8192, 96, 32).unwrap();
        assert_eq!(stepped.min_frames(), 96);
        assert_eq!(stepped.max_frames(), Some(8192));
        assert!(stepped.supports(160));
        assert!(!stepped.supports(144));
        assert!(!stepped.supports(8192));

        let doubled = BufferSupport::asio(96, 3072, 192, -1).unwrap();
        assert!(doubled.supports(192));
        assert!(!doubled.supports(256));
        assert!(!doubled.supports(288));
        let fixed = BufferSupport::asio(64, 512, 96, 0).unwrap();
        assert!(fixed.supports(96));
        assert!(!fixed.supports(512));
        assert!(BufferSupport::asio(64, 512, 1024, 0).is_none());
    }

    #[test]
    fn exclusive_minimum_does_not_imply_a_hardware_maximum_or_alignment() {
        let support = BufferSupport::exclusive(289);
        assert_eq!(support.min_frames(), 289);
        assert_eq!(support.max_frames(), None);
        assert!(!support.supports(288));
        assert!(!support.supports(289));
        assert!(support.supports(292));
        assert!(support.supports(4096));
        assert!(!support.supports(4100));
    }
}
