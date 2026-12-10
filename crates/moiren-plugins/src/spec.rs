//! Shared plugin metadata types and the realtime instance contract.
//!
//! The engine automates plugins as [`PluginParameterSpec`] tables whose units
//! are format-specific: CLAP exposes plain values, VST2 and VST3 expose
//! normalized `0..1` values. `min`/`max` therefore describe the format's own
//! unit and map one-to-one onto the engine's `ParamDomain::Float`.

use std::{num::NonZeroU32, path::PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Why a scanned plugin cannot be adapted to the host's equal-width effect bus.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
pub enum PluginSupportError {
    #[error("plugin has no usable main audio bus pair (input {input}, output {output})")]
    NoAudioPorts { input: u32, output: u32 },
    #[error("plugin main bus widths differ (input {input}, output {output})")]
    MismatchedBusWidths { input: u32, output: u32 },
}

pub(crate) fn effect_bus_width(input: u32, output: u32) -> Result<NonZeroU32, PluginSupportError> {
    let width = NonZeroU32::new(output)
        .filter(|_| input > 0)
        .ok_or(PluginSupportError::NoAudioPorts { input, output })?;
    if input != output {
        return Err(PluginSupportError::MismatchedBusWidths { input, output });
    }
    Ok(width)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginFormat {
    Clap,
    Vst3,
    Vst2,
}

impl PluginFormat {
    /// Human-facing label; also the storage tag of serialized settings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Clap => "CLAP",
            Self::Vst3 => "VST3",
            Self::Vst2 => "VST2",
        }
    }
}

/// One host-facing plugin parameter in the format's automation unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginParameterSpec {
    /// Format-specific stable parameter identity (CLAP param id, VST3 ParamID,
    /// VST2 parameter index).
    pub id: u32,
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub automatable: bool,
    /// The parameter moves in whole steps. Display hint only: automation
    /// values stay floating point in every format.
    pub stepped: bool,
}

/// Why an audio bus exists, as the format reports it. `Main` names the
/// primary pair, and the descriptor keeps those widths in
/// `input_channels` / `output_channels`, so buses listed in
/// [`PluginBusLayout`] only ever carry `Sidechain` or `Aux`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginBusRole {
    Main,
    Sidechain,
    Aux,
}

/// One audio bus besides the main pair (design 27 §4.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAudioBus {
    /// Format-native index: the bus index for VST3 / CLAP, the first channel
    /// for VST2.
    pub index: u32,
    pub name: String,
    pub channels: u32,
    pub role: PluginBusRole,
    /// The plugin asks the host to activate this bus by default (VST3
    /// `kDefaultActive`).
    #[serde(default)]
    pub default_active: bool,
}

/// Audio buses beyond the main pair. The main widths stay in
/// `PluginDescriptor::input_channels` / `output_channels` so the main bus
/// width has exactly one source of truth.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBusLayout {
    #[serde(default)]
    pub aux_inputs: Vec<PluginAudioBus>,
    #[serde(default)]
    pub aux_outputs: Vec<PluginAudioBus>,
}

/// Everything the host knows about a loadable plugin. Scanned descriptors may
/// carry zero channel counts when a format cannot answer without
/// instantiation; a live instance always reports the real values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub format: PluginFormat,
    /// Module binary (or bundle root) the plugin was loaded from.
    pub path: PathBuf,
    /// Stable format-specific identity: CLAP plugin id, VST3 class CID text,
    /// VST2 `uniqueId` plus effect name.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// Main audio bus channel counts, always the widths of the main bus pair
    /// even when the descriptor lists further buses in `buses`. This host
    /// only links plugins whose main input and output buses have equal width.
    pub input_channels: u32,
    pub output_channels: u32,
    pub is_synth: bool,
    pub has_editor: bool,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Audio buses beyond the main pair. Empty until a format backend fills
    /// it; the widths above stay the main pair's.
    #[serde(default)]
    pub buses: PluginBusLayout,
}

impl PluginDescriptor {
    /// Validate that the main effect bus pair has one supported, equal width.
    /// Buses declared in `buses` beyond the main pair do not participate, and
    /// synth status is descriptive metadata that does not change this rule.
    pub fn effect_bus_width(&self) -> Result<NonZeroU32, PluginSupportError> {
        effect_bus_width(self.input_channels, self.output_channels)
    }

    /// The bus width a plugin node must have; this host requires equal-width
    /// main buses so the node's single `channels` value serves both ports.
    pub fn channels(&self) -> u32 {
        self.output_channels
    }

    /// All declared non-main input buses in declaration order, regardless of
    /// role. Empty until a format backend fills the layout.
    pub fn aux_input_buses(&self) -> &[PluginAudioBus] {
        &self.buses.aux_inputs
    }

    /// The declared sidechain input buses in declaration order. `Aux` inputs
    /// are not sidechains and are skipped here.
    pub fn sidechain_inputs(&self) -> impl Iterator<Item = &PluginAudioBus> {
        self.buses
            .aux_inputs
            .iter()
            .filter(|bus| bus.role == PluginBusRole::Sidechain)
    }

    /// Stable library key for one scanned plugin: the format, the
    /// format-specific plugin id, and the module path, joined with `|`. Two
    /// descriptors share a key only if the same plugin id lives in the same
    /// binary file; the path component keeps duplicate installs of one id in
    /// different files distinct. Keys survive rescans as long as the module
    /// does not move.
    pub fn stable_id(&self) -> String {
        format!(
            "{}|{}|{}",
            self.format.label(),
            self.id,
            self.path.display()
        )
    }
}

/// One parameter change to apply at the first frame of a `process` call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PluginParamEvent {
    pub parameter: u32,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PluginError {
    #[error("plugin module failed to load: {0}")]
    Load(String),
    #[error("plugin entry point missing or invalid: {0}")]
    Entry(String),
    #[error("plugin rejected initialization or activation: {0}")]
    Init(String),
    #[error("plugin has no usable main audio bus pair (input {input}, output {output})")]
    NoAudioPorts { input: u32, output: u32 },
    #[error("plugin state transfer failed: {0}")]
    State(String),
    #[error("plugin panicked across the ABI during {call} (plugin: {path}): {message}")]
    PluginPanic {
        call: &'static str,
        path: String,
        message: String,
    },
}

/// Failures from the audio callback contain only inline data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PluginProcessError {
    #[error("CLAP process returned CLAP_PROCESS_ERROR")]
    Clap,
    #[error("IAudioProcessor::process returned 0x{0:08X}")]
    Vst3(i32),
    #[error("processReplacing vanished after construction")]
    Vst2MissingProcess,
    #[error("received {received} parameter events but prepared for {capacity}")]
    ParameterCapacity { received: usize, capacity: usize },
}

#[cfg(test)]
mod support_tests {
    use super::*;

    fn sample_descriptor() -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Clap,
            path: PathBuf::new(),
            id: "id".into(),
            name: "name".into(),
            vendor: String::new(),
            version: String::new(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout::default(),
        }
    }

    #[test]
    fn effect_bus_width_checks_nonzero_equal_width_and_allows_synth_label() {
        let descriptor = PluginDescriptor {
            is_synth: true,
            ..sample_descriptor()
        };
        assert_eq!(descriptor.effect_bus_width().unwrap().get(), 2);
        let mut invalid = descriptor.clone();
        invalid.input_channels = 0;
        assert_eq!(
            invalid.effect_bus_width(),
            Err(PluginSupportError::NoAudioPorts {
                input: 0,
                output: 2
            })
        );
        invalid.input_channels = 1;
        invalid.output_channels = 0;
        assert_eq!(
            invalid.effect_bus_width(),
            Err(PluginSupportError::NoAudioPorts {
                input: 1,
                output: 0
            })
        );
        invalid.output_channels = 2;
        assert_eq!(
            invalid.effect_bus_width(),
            Err(PluginSupportError::MismatchedBusWidths {
                input: 1,
                output: 2
            })
        );
    }

    #[test]
    fn descriptor_json_without_buses_reads_as_an_empty_layout() {
        // A cache or report written before `buses` existed carries no such
        // key; it must load as "no buses declared", not fail.
        let json = r#"{
            "format": "Clap",
            "path": "/plugins/gain.clap",
            "id": "org.example.gain",
            "name": "Gain",
            "vendor": "Example",
            "version": "1.0",
            "input_channels": 2,
            "output_channels": 2,
            "is_synth": false,
            "has_editor": false
        }"#;
        let descriptor: PluginDescriptor = serde_json::from_str(json).unwrap();
        assert_eq!(descriptor.buses, PluginBusLayout::default());
        assert!(descriptor.aux_input_buses().is_empty());
        assert!(descriptor.sidechain_inputs().next().is_none());
    }

    #[test]
    fn sidechain_inputs_keep_declaration_order_and_skip_aux() {
        let mut descriptor = sample_descriptor();
        descriptor.buses.aux_inputs = vec![
            PluginAudioBus {
                index: 1,
                name: "First sidechain".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: true,
            },
            PluginAudioBus {
                index: 3,
                name: "Aux".into(),
                channels: 1,
                role: PluginBusRole::Aux,
                default_active: false,
            },
            PluginAudioBus {
                index: 5,
                name: "Second sidechain".into(),
                channels: 1,
                role: PluginBusRole::Sidechain,
                default_active: false,
            },
        ];
        let names: Vec<_> = descriptor
            .sidechain_inputs()
            .map(|bus| bus.name.as_str())
            .collect();
        assert_eq!(names, ["First sidechain", "Second sidechain"]);
        // `aux_input_buses` keeps every declared bus regardless of role.
        assert_eq!(descriptor.aux_input_buses().len(), 3);
    }

    #[test]
    fn descriptor_buses_round_trip_through_json() {
        let mut descriptor = sample_descriptor();
        descriptor.buses.aux_inputs.push(PluginAudioBus {
            index: 2,
            name: "Sidechain in".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: true,
        });
        descriptor.buses.aux_outputs.push(PluginAudioBus {
            index: 1,
            name: "Aux out".into(),
            channels: 1,
            role: PluginBusRole::Aux,
            default_active: false,
        });
        let bytes = serde_json::to_vec(&descriptor).unwrap();
        assert_eq!(
            serde_json::from_slice::<PluginDescriptor>(&bytes).unwrap(),
            descriptor
        );
    }
}
