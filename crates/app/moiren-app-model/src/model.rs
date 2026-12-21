//! Session and plugin-scan intent: the validated request vocabulary the
//! service dispatches on, defined as plain data so projects and the UI can
//! carry the same values.

use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum InputSelection {
    Physical { endpoint_id: String },
    Tone { frequency_hz: f64 },
}
impl InputSelection {
    /// The source-domain half of [`SessionSpec::validate`]; graph candidates
    /// use it directly instead of constructing a throwaway spec.
    pub fn validate(&self) -> Result<(), DispatchError> {
        let source_valid = match self {
            InputSelection::Physical { endpoint_id } => endpoint_valid(endpoint_id),
            InputSelection::Tone { frequency_hz } => {
                frequency_hz.is_finite() && *frequency_hz > 0.0 && *frequency_hz < 24000.0
            }
        };
        source_valid
            .then_some(())
            .ok_or(DispatchError::InvalidConfig)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSpec {
    pub source: InputSelection,
    pub output_endpoint_id: String,
    pub gain: f64,
    pub pan: f64,
    pub max_block_frames: usize,
}
impl SessionSpec {
    pub fn validate(&self) -> Result<(), DispatchError> {
        self.source.validate()?;
        if !endpoint_valid(&self.output_endpoint_id)
            || !valid_gain_pan(self.gain, self.pan)
            || !(1..=4096).contains(&self.max_block_frames)
        {
            return Err(DispatchError::InvalidConfig);
        }
        Ok(())
    }
}

fn endpoint_valid(id: &str) -> bool {
    !id.is_empty() && !id.contains('\0')
}
pub fn valid_gain_pan(gain: f64, pan: f64) -> bool {
    gain.is_finite()
        && pan.is_finite()
        && (0.0..=1.0).contains(&gain)
        && (-1.0..=1.0).contains(&pan)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    Busy,
    Exiting,
    Disconnected,
    InvalidConfig,
    GenerationExhausted,
    RequestIdExhausted,
}

/// Display yields the stable English sentence that doubles as a `zh-CN.yml`
/// catalog key; the UI translates it at paint.
impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DispatchError::Busy => "The audio service is busy; try again in a moment.",
            DispatchError::Exiting => "The audio service is shutting down.",
            DispatchError::Disconnected => "The audio service is disconnected.",
            DispatchError::InvalidConfig => "The audio service rejected the request as invalid.",
            DispatchError::GenerationExhausted => {
                "Too many audio sessions have been started. Restart the application to continue."
            }
            DispatchError::RequestIdExhausted => {
                "Too many pending requests. Restart the application to continue."
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginScanConfig {
    pub use_default_folders: bool,
    pub folders: Vec<PathBuf>,
    /// Explicit files or VST3 bundle roots. Each resolves to at most one module.
    pub files: Vec<PathBuf>,
}

impl PluginScanConfig {
    pub fn valid(&self) -> bool {
        self.folders
            .iter()
            .chain(&self.files)
            .all(|path| valid_plugin_path(path))
    }
}

impl Default for PluginScanConfig {
    fn default() -> Self {
        Self {
            use_default_folders: true,
            folders: Vec::new(),
            files: Vec::new(),
        }
    }
}

pub fn valid_plugin_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && !path.as_os_str().as_encoded_bytes().contains(&0)
}

#[cfg(test)]
mod tests {
    use super::DispatchError;

    #[test]
    fn dispatch_error_display_uses_catalog_sentences() {
        for (error, sentence) in [
            (
                DispatchError::Busy,
                "The audio service is busy; try again in a moment.",
            ),
            (
                DispatchError::Exiting,
                "The audio service is shutting down.",
            ),
            (
                DispatchError::Disconnected,
                "The audio service is disconnected.",
            ),
            (
                DispatchError::InvalidConfig,
                "The audio service rejected the request as invalid.",
            ),
            (
                DispatchError::GenerationExhausted,
                "Too many audio sessions have been started. Restart the application to continue.",
            ),
            (
                DispatchError::RequestIdExhausted,
                "Too many pending requests. Restart the application to continue.",
            ),
        ] {
            assert_eq!(error.to_string(), sentence);
        }
    }
}
