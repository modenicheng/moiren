//! Shared plugin metadata and diagnostics for Settings and the node inspector.

use std::{borrow::Cow, io, path::Path};

use moiren_i18n::t;
use moiren_plugins::{
    sandbox::{PluginClassIdentity, ProbeFailureKind, SandboxError},
    scan::DiscoveryFailureKind,
    spec::{PluginBusRole, PluginDescriptor, PluginFormat, PluginSupportError},
};

use crate::service::{PluginProbeFailureKind, PluginScanPhase};
use crate::ui::ports::InputMark;

pub(crate) fn scan_phase_text(phase: PluginScanPhase) -> Option<Cow<'static, str>> {
    match phase {
        PluginScanPhase::Idle => None,
        PluginScanPhase::Discovering => Some(t!("Discovering plugin files…")),
        PluginScanPhase::Scanning => Some(t!("Scanning plugins…")),
        PluginScanPhase::Cancelling => Some(t!("Cancelling plugin scan…")),
    }
}

pub(crate) fn format_name(format: PluginFormat) -> Cow<'static, str> {
    match format {
        PluginFormat::Clap => t!("CLAP"),
        PluginFormat::Vst3 => t!("VST3"),
        PluginFormat::Vst2 => t!("VST2"),
    }
}

pub(crate) fn channel_summary(descriptor: &PluginDescriptor) -> String {
    let input = descriptor.input_channels;
    let output = descriptor.output_channels;
    match (input, output) {
        (0, 0) => t!("Unknown").into_owned(),
        _ if input == output => t!("%{channels} ch", channels = output).into_owned(),
        _ => t!(
            "%{input} in / %{output} out",
            input = input,
            output = output
        )
        .into_owned(),
    }
}

/// The declared non-main input buses as the inspector's assignment block
/// lists them (design 27 §3.2): each bus's own name over `SC · n ch` or
/// `AUX · n ch` — the role the format reported (R-8: only a declared
/// sidechain is called `SC`; anything unconfirmed, or a mislabelled main
/// bus, takes the least claim `AUX`) and the bus's native width. A bus the
/// format left unnamed is listed under its role term rather than a blank
/// label. The main pair's width stays in [`channel_summary`]; a plugin
/// without extra input buses yields nothing, so no surface invents a
/// sidechain it lacks.
pub(crate) fn aux_input_summary(descriptor: &PluginDescriptor) -> Vec<(String, String)> {
    descriptor
        .buses
        .aux_inputs
        .iter()
        .map(|bus| {
            let mark = match bus.role {
                PluginBusRole::Sidechain => InputMark::Sidechain,
                PluginBusRole::Aux | PluginBusRole::Main => InputMark::Aux,
            };
            let role = mark.term().unwrap_or("AUX");
            let name = if bus.name.trim().is_empty() {
                role.to_owned()
            } else {
                bus.name.clone()
            };
            (
                name,
                t!(
                    "%{role} · %{channels} ch",
                    role = role,
                    channels = bus.channels
                )
                .into_owned(),
            )
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum PluginCategory {
    Instrument,
    EqAndFilter,
    Dynamics,
    ReverbAndDelay,
    Modulation,
    DriveAndSaturation,
    SpatialAndSurround,
    PitchAndTime,
    MeterAndAnalysis,
    Restoration,
    Mastering,
    Utility,
    OtherEffect,
}

impl PluginCategory {
    pub(crate) fn label(self) -> Cow<'static, str> {
        match self {
            Self::Instrument => t!("Instruments"),
            Self::EqAndFilter => t!("EQ & Filters"),
            Self::Dynamics => t!("Dynamics"),
            Self::ReverbAndDelay => t!("Reverb & Delay"),
            Self::Modulation => t!("Modulation"),
            Self::DriveAndSaturation => t!("Drive & Saturation"),
            Self::SpatialAndSurround => t!("Spatial & Surround"),
            Self::PitchAndTime => t!("Pitch & Time"),
            Self::MeterAndAnalysis => t!("Metering & Analysis"),
            Self::Restoration => t!("Restoration"),
            Self::Mastering => t!("Mastering"),
            Self::Utility => t!("Utility"),
            Self::OtherEffect => t!("Other Effects"),
        }
    }

    pub(crate) fn sort_key(self) -> usize {
        match self {
            Self::Instrument => 0,
            Self::EqAndFilter => 1,
            Self::Dynamics => 2,
            Self::ReverbAndDelay => 3,
            Self::Modulation => 4,
            Self::DriveAndSaturation => 5,
            Self::SpatialAndSurround => 6,
            Self::PitchAndTime => 7,
            Self::MeterAndAnalysis => 8,
            Self::Restoration => 9,
            Self::Mastering => 10,
            Self::Utility => 11,
            Self::OtherEffect => 12,
        }
    }

    fn search_keywords(self) -> &'static str {
        match self {
            Self::Instrument => "instrument synth synthesizer sampler generator 乐器 合成器 采样器",
            Self::EqAndFilter => "eq equalizer filter 均衡 滤波",
            Self::Dynamics => {
                "dynamics compressor limiter gate expander de-esser 动态 压缩 限制 门限 扩展"
            }
            Self::ReverbAndDelay => "reverb delay echo ambience 混响 延迟 回声",
            Self::Modulation => {
                "modulation chorus flanger phaser tremolo vibrato 调制 合唱 镶边 相位"
            }
            Self::DriveAndSaturation => {
                "distortion saturator saturation overdrive fuzz amp 失真 饱和 过载"
            }
            Self::SpatialAndSurround => {
                "spatial surround binaural panner stereo 空间 环绕 声像 立体声"
            }
            Self::PitchAndTime => "pitch shifter tuning harmonizer granular 音高 变调 时间",
            Self::MeterAndAnalysis => {
                "analyzer analyser meter loudness spectrum 电平 表头 频谱 分析"
            }
            Self::Restoration => "restoration denoise repair hum 修复 降噪",
            Self::Mastering => "mastering maximizer 母带",
            Self::Utility => "utility gain trim routing splitter 工具 增益 路由",
            Self::OtherEffect => "effect fx 效果器",
        }
    }
}

pub(crate) fn normalize_category(descriptor: &PluginDescriptor) -> PluginCategory {
    if descriptor.is_synth {
        return PluginCategory::Instrument;
    }
    let mut best: Option<PluginCategory> = None;
    for raw in &descriptor.categories {
        let token = raw.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        if token.is_empty() {
            continue;
        }
        let matched = match token.as_str() {
            "instrument" | "synth" | "synthesizer" | "sampler" | "generator" | "drum" | "piano"
            | "organ" => Some(PluginCategory::Instrument),
            "eq" | "equalizer" | "filter" | "highpass" | "lowpass" => {
                Some(PluginCategory::EqAndFilter)
            }
            "dynamics" | "compressor" | "limiter" | "gate" | "expander" | "transient"
            | "transient-shaper" | "de-esser" | "deesser" | "multiband" => {
                Some(PluginCategory::Dynamics)
            }
            "reverb" | "delay" | "echo" | "ambience" | "room" | "convolution" => {
                Some(PluginCategory::ReverbAndDelay)
            }
            "modulation" | "chorus" | "flanger" | "phaser" | "tremolo" | "vibrato" | "rotary" => {
                Some(PluginCategory::Modulation)
            }
            "distortion" | "saturator" | "saturation" | "overdrive" | "fuzz" | "amp"
            | "bitcrush" | "waveshaper" => Some(PluginCategory::DriveAndSaturation),
            "spatial" | "surround" | "binaural" | "ambisonic" | "3d" | "panner" | "panning"
            | "stereo" => Some(PluginCategory::SpatialAndSurround),
            "pitch" | "pitch-shifter" | "pitch-shift" | "tuning" | "autotune" | "harmonizer"
            | "time-stretch" | "timestretch" | "granular" => Some(PluginCategory::PitchAndTime),
            "analyzer" | "analyser" | "meter" | "metering" | "loudness" | "spectrum"
            | "oscilloscope" | "tuner" => Some(PluginCategory::MeterAndAnalysis),
            "restoration" | "noise-reduction" | "denoise" | "de-noise" | "declick" | "repair" => {
                Some(PluginCategory::Restoration)
            }
            "mastering" | "maximizer" => Some(PluginCategory::Mastering),
            "utility" | "tools" | "gain" | "trim" | "phase" | "routing" | "splitter" | "mixer" => {
                Some(PluginCategory::Utility)
            }
            _ => None,
        };
        if let Some(category) = matched {
            if category == PluginCategory::Instrument {
                return category;
            }
            best = Some(best.map_or(category, |prev| {
                if category.sort_key() < prev.sort_key() {
                    category
                } else {
                    prev
                }
            }));
        }
    }
    best.unwrap_or(PluginCategory::OtherEffect)
}

pub(crate) fn descriptor_matches(descriptor: &PluginDescriptor, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    let category = normalize_category(descriptor);
    matches_plugin(
        descriptor.format,
        &descriptor.path,
        [&descriptor.name, &descriptor.vendor, &descriptor.version],
        &descriptor.categories,
        Some(category),
        &q,
    )
}

pub(crate) fn class_matches(identity: &PluginClassIdentity, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    matches_plugin(
        identity.format,
        &identity.module,
        [&identity.name, &identity.vendor, &identity.version],
        &identity.categories,
        None,
        &q,
    )
}

fn matches_plugin(
    format: PluginFormat,
    path: &Path,
    fields: [&str; 3],
    categories: &[String],
    normalized: Option<PluginCategory>,
    query: &str,
) -> bool {
    query.is_empty()
        || fields
            .into_iter()
            .any(|value| value.to_lowercase().contains(query))
        || categories
            .iter()
            .any(|value| value.to_lowercase().contains(query))
        || normalized.is_some_and(|category| {
            category.search_keywords().contains(query)
                || category.label().to_lowercase().contains(query)
        })
        || format.label().to_ascii_lowercase().contains(query)
        || path.to_string_lossy().to_lowercase().contains(query)
}

pub(crate) fn unsupported_reason(reason: &PluginSupportError) -> String {
    match reason {
        PluginSupportError::NoAudioPorts { input, output } => t!(
            "No usable main audio bus pair (%{input} in / %{output} out)",
            input = input,
            output = output
        ),
        PluginSupportError::MismatchedBusWidths { input, output } => t!(
            "Main audio bus widths differ (%{input} in / %{output} out)",
            input = input,
            output = output
        ),
    }
    .into_owned()
}

pub(crate) fn failure_kind(kind: &PluginProbeFailureKind) -> String {
    match kind {
        PluginProbeFailureKind::Class { kind, .. } => match kind {
            ProbeFailureKind::Discovery(DiscoveryFailureKind::MissingPlatformBinary) => {
                t!("The VST3 bundle has no binary for this platform").into_owned()
            }
            ProbeFailureKind::Enumeration(error) => {
                t!("Could not read the plugin classes: %{error}", error = error).into_owned()
            }
            ProbeFailureKind::Instantiation(error) => t!(
                "Could not create a plugin instance: %{error}",
                error = error
            )
            .into_owned(),
        },
        PluginProbeFailureKind::Process(error) => sandbox_error(error),
        PluginProbeFailureKind::Metadata(kind) => {
            let error = io::Error::from(*kind).to_string();
            t!(
                "Could not read the plugin file metadata: %{error}",
                error = error
            )
            .into_owned()
        }
    }
}

pub(crate) fn sandbox_error(error: &SandboxError) -> String {
    match error {
        SandboxError::Spawn(error) => t!(
            "Could not start the plugin scanner: %{error}",
            error = error
        ),
        SandboxError::Timeout => t!("The plugin scanner timed out"),
        SandboxError::Crashed(Some(code)) => t!(
            "The plugin scanner crashed (exit code %{code})",
            code = code
        ),
        SandboxError::Crashed(None) => t!("The plugin scanner crashed"),
        SandboxError::Failed(error) => t!("The plugin scan failed: %{error}", error = error),
        SandboxError::InvalidReport(error) => t!(
            "Could not read the plugin scan report: %{error}",
            error = error
        ),
    }
    .into_owned()
}

pub(crate) fn scan_error(cause: &str) -> String {
    match cause {
        "Plugin scan locations contain an invalid path" => {
            t!("Plugin scan locations contain an invalid path")
        }
        "One or more selected paths cannot be imported as plugins" => {
            t!("One or more selected paths cannot be imported as plugins")
        }
        "The selected plugin module could not be retried" => {
            t!("The selected plugin module could not be retried")
        }
        "Plugin scanning requires the managed audio service" => {
            t!("Plugin scanning requires the managed audio service")
        }
        _ => t!("Plugin scanning could not be completed"),
    }
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_plugins::spec::PluginBusLayout;

    fn sample_descriptor(is_synth: bool, categories: &[&str]) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Vst3,
            path: Path::new("/plugins/sample.vst3").to_path_buf(),
            id: "id.sample".into(),
            name: "Pro-Q".into(),
            vendor: "Fab".into(),
            version: "1.0".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth,
            has_editor: true,
            categories: categories.iter().map(|s| (*s).into()).collect(),
            buses: PluginBusLayout::default(),
        }
    }

    #[test]
    fn normalize_category_prefers_specific_effect_subcategories_and_synth_flag() {
        assert_eq!(
            normalize_category(&sample_descriptor(false, &["Fx", "EQ"])),
            PluginCategory::EqAndFilter
        );
        assert_eq!(
            normalize_category(&sample_descriptor(false, &["audio-effect", "compressor"])),
            PluginCategory::Dynamics
        );
        assert_eq!(
            normalize_category(&sample_descriptor(true, &["Fx", "EQ"])),
            PluginCategory::Instrument
        );
        assert_eq!(
            normalize_category(&sample_descriptor(false, &["Fx"])),
            PluginCategory::OtherEffect
        );
    }

    #[test]
    fn descriptor_matches_checks_categories_and_normalized_labels() {
        let eq = sample_descriptor(false, &["Fx", "EQ"]);
        assert!(descriptor_matches(&eq, "filter"));
        assert!(descriptor_matches(&eq, "均衡"));
        assert!(descriptor_matches(&eq, "fab"));
        assert!(!descriptor_matches(&eq, "reverb"));
    }

    /// The bus summary lists every declared extra input in declaration
    /// order, by the role the format reported and at its own width; a plugin
    /// without extra inputs lists nothing, and a mislabelled main bus takes
    /// the least claim rather than being called a sidechain.
    #[test]
    fn aux_input_summary_names_each_declared_bus_by_role_and_native_width() {
        let plain = sample_descriptor(false, &["Fx"]);
        assert!(aux_input_summary(&plain).is_empty());

        let mut sidechained = sample_descriptor(false, &["Dynamics"]);
        sidechained.buses.aux_inputs = vec![
            moiren_plugins::spec::PluginAudioBus {
                index: 1,
                name: "Sidechain In".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: false,
            },
            moiren_plugins::spec::PluginAudioBus {
                index: 3,
                name: "Aux".into(),
                channels: 1,
                role: PluginBusRole::Aux,
                default_active: false,
            },
            moiren_plugins::spec::PluginAudioBus {
                index: 5,
                name: "Odd".into(),
                channels: 4,
                role: PluginBusRole::Main,
                default_active: false,
            },
            // A bus the format left unnamed is listed under its role term.
            moiren_plugins::spec::PluginAudioBus {
                index: 7,
                name: "  ".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: false,
            },
        ];
        let rows = aux_input_summary(&sidechained);
        assert_eq!(
            rows.iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["Sidechain In", "Aux", "Odd", "SC"]
        );
        let line = |role: &str, channels: u32| {
            t!("%{role} · %{channels} ch", role = role, channels = channels).into_owned()
        };
        assert_eq!(rows[0].1, line("SC", 2));
        assert_eq!(rows[1].1, line("AUX", 1));
        assert_eq!(rows[2].1, line("AUX", 4), "the least claim");
        assert_eq!(rows[3].1, line("SC", 2));
        // The main pair's width is untouched by the extra buses.
        assert_eq!(
            channel_summary(&sidechained),
            t!("%{channels} ch", channels = 2).into_owned()
        );
    }
}
