//! Shared plugin metadata and diagnostics for Settings and the node inspector.

use std::{borrow::Cow, io, path::Path};

use moiren_plugins::{
    sandbox::{PluginClassIdentity, ProbeFailureKind, SandboxError},
    scan::DiscoveryFailureKind,
    spec::{PluginDescriptor, PluginFormat, PluginSupportError},
};
use rust_i18n::t;

use crate::service::{PluginProbeFailureKind, PluginScanPhase};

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

pub(crate) fn descriptor_matches(descriptor: &PluginDescriptor, query: &str) -> bool {
    matches(
        descriptor.format,
        &descriptor.path,
        [&descriptor.name, &descriptor.vendor, &descriptor.version],
        query,
    )
}

pub(crate) fn class_matches(identity: &PluginClassIdentity, query: &str) -> bool {
    matches(
        identity.format,
        &identity.module,
        [&identity.name, &identity.vendor, &identity.version],
        query,
    )
}

fn matches(format: PluginFormat, path: &Path, fields: [&str; 3], query: &str) -> bool {
    query.is_empty()
        || fields
            .into_iter()
            .any(|value| value.to_lowercase().contains(query))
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
