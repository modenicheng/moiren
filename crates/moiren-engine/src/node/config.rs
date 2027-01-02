//! Control-side IO intent. These values never open devices or own audio buffers.
use super::VirtualEndpointId;
use crate::audio_config::{AudioBackend, SampleFormat};
use crate::boundary::{CaptureIntent, ClockRole};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultDeviceRole {
    Console,
    Multimedia,
    Communications,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointSelector {
    /// Preserve opaque IDs exactly; a missing pinned endpoint stays unresolved.
    PinnedEndpoint {
        endpoint_id: String,
        stable_id: Option<String>,
    },
    /// Capture/render direction is determined by the owning node.
    FollowDefault(DefaultDeviceRole),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceMode {
    #[default]
    Shared,
    Exclusive,
}

impl DeviceMode {
    /// Display-name registry entry translated at paint (`t!(mode.title())`),
    /// mirroring [`crate::audio_config::AudioBackend::title`]. Debug stays for
    /// logs and plumbing; visible text must come from these keys.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Shared => "Shared",
            Self::Exclusive => "Exclusive",
        }
    }
}

/// Desired hardware settings, not negotiated format or a promise of support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceOptions {
    pub backend: AudioBackend,
    pub mode: DeviceMode,
    pub hardware_sample_rate: Option<u32>,
    pub sample_format: SampleFormat,
    pub period_frames: Option<usize>,
    pub clock_role: ClockRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputSource {
    Physical(EndpointSelector),
    /// Audio rendered by external clients into a virtual playback endpoint.
    /// This is a graph source; backend preparation resolves the persistent ID.
    VirtualPlayback {
        endpoint_id: VirtualEndpointId,
    },
    /// Persistent selector; the backend resolves a live process identity.
    Application {
        executable: String,
        intent: CaptureIntent,
    },
    Software {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    Physical(EndpointSelector),
    /// Graph audio supplied to external clients through a virtual microphone.
    /// This is a graph sink, independent of the physical device backend setting.
    VirtualMicrophone {
        endpoint_id: VirtualEndpointId,
    },
    Software {
        name: String,
    },
}

/// Canonical software selector name for an unbound Source or Sink node.
/// Backends bind it to a silent source or discard sink without opening
/// hardware or claiming the physical clock master.
pub const UNBOUND_SOFTWARE_NAME: &str = "moiren:unbound";

/// One multichannel output port, no graph input ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputConfig {
    pub source: InputSource,
    pub channels: usize,
    pub device: DeviceOptions,
}

/// One multichannel input port, no graph output ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputConfig {
    pub target: OutputTarget,
    pub channels: usize,
    pub device: DeviceOptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum IoConfigError {
    #[error("an IO port must carry at least one channel")]
    InvalidChannels,
    #[error("a virtual endpoint must carry one or two channels")]
    InvalidVirtualChannels,
    #[error("an endpoint, executable or software selector is empty")]
    InvalidSelector,
    #[error("requested hardware sample rate or period is zero")]
    InvalidDeviceOptions,
}

fn validate_text(value: &str) -> Result<(), IoConfigError> {
    if value.trim().is_empty() {
        Err(IoConfigError::InvalidSelector)
    } else {
        Ok(())
    }
}

impl EndpointSelector {
    pub fn validate(&self) -> Result<(), IoConfigError> {
        if let Self::PinnedEndpoint {
            endpoint_id,
            stable_id,
        } = self
        {
            validate_text(endpoint_id)?;
            if let Some(id) = stable_id {
                validate_text(id)?;
            }
        }
        Ok(())
    }
}

impl DeviceOptions {
    pub fn validate(&self) -> Result<(), IoConfigError> {
        if self.hardware_sample_rate == Some(0) || self.period_frames == Some(0) {
            Err(IoConfigError::InvalidDeviceOptions)
        } else {
            Ok(())
        }
    }
}

impl InputConfig {
    pub fn validate(&self) -> Result<(), IoConfigError> {
        if self.channels == 0 {
            return Err(IoConfigError::InvalidChannels);
        }
        self.device.validate()?;
        match &self.source {
            InputSource::Physical(endpoint) => endpoint.validate(),
            InputSource::VirtualPlayback { .. } => validate_virtual_channels(self.channels),
            InputSource::Application { executable, .. } => validate_text(executable),
            InputSource::Software { name } => validate_text(name),
        }
    }
}

impl OutputConfig {
    pub fn validate(&self) -> Result<(), IoConfigError> {
        if self.channels == 0 {
            return Err(IoConfigError::InvalidChannels);
        }
        self.device.validate()?;
        match &self.target {
            OutputTarget::Physical(endpoint) => endpoint.validate(),
            OutputTarget::VirtualMicrophone { .. } => validate_virtual_channels(self.channels),
            OutputTarget::Software { name } => validate_text(name),
        }
    }
}

fn validate_virtual_channels(channels: usize) -> Result<(), IoConfigError> {
    if (1..=2).contains(&channels) {
        Ok(())
    } else {
        Err(IoConfigError::InvalidVirtualChannels)
    }
}
