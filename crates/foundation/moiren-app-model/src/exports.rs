//! Control-side export intent: the portable virtual-endpoint vocabulary and
//! its validation. No driver is opened here.

use std::collections::BTreeSet;

use moiren_core::graph::{LogicalGraph, NodeId, NodeKind};
use moiren_engine::node::VirtualEndpointId;
use serde::{Deserialize, Serialize};

pub const MAX_EXPORTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportDirection {
    Playback,
    Microphone,
}

impl ExportDirection {
    pub fn node_kind(self) -> NodeKind {
        match self {
            Self::Playback => NodeKind::Source,
            Self::Microphone => NodeKind::Sink,
        }
    }

    /// Display-name registry entry translated at paint (`t!(direction.title())`),
    /// mirroring `AudioLatencyProfile::title`. Debug stays for logs and plumbing;
    /// visible text must come from these keys.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Microphone => "Microphone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportIntent {
    pub endpoint_id: VirtualEndpointId,
    pub direction: ExportDirection,
    pub name: String,
    pub channels: usize,
    pub enabled: bool,
    /// A graph IO node, never a native handle or a runtime driver identity.
    pub binding: Option<NodeId>,
}

impl ExportIntent {
    pub fn validate(&self) -> Result<(), String> {
        validate_export_name_channels(&self.name, self.channels)
    }
}

pub fn validate_export_name_channels(name: &str, channels: usize) -> Result<(), String> {
    if name.trim().is_empty()
        || name.encode_utf16().count() > 63
        || name.chars().any(|c| c < '\u{20}')
    {
        return Err(
            "export name must contain 1..63 UTF-16 units without control characters".into(),
        );
    }
    if !(1..=2).contains(&channels) {
        return Err("virtual exports support only mono or stereo".into());
    }
    Ok(())
}

pub fn validate_exports(exports: &[ExportIntent], graph: &LogicalGraph) -> Result<(), String> {
    if exports.len() > MAX_EXPORTS {
        return Err("at most 64 virtual exports are supported".into());
    }
    let mut ids = BTreeSet::new();
    let mut bindings = BTreeSet::new();
    for export in exports {
        export.validate()?;
        if !ids.insert(export.endpoint_id) {
            return Err("duplicate virtual endpoint identity".into());
        }
        if let Some(binding) = export.binding {
            let node = graph.get_node(binding).map_err(|error| error.to_string())?;
            if node.kind() != export.direction.node_kind() || node.channels() != export.channels {
                return Err("export direction or channels differ from its graph binding".into());
            }
            if !bindings.insert(binding) {
                return Err("a graph IO node may bind only one virtual export".into());
            }
        }
    }
    Ok(())
}

/// Machine-local authorization. This type is deliberately absent from projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportAuthorization {
    pub endpoint_id: VirtualEndpointId,
    pub allow_default: bool,
}

pub fn validate_export_authorizations(values: &[ExportAuthorization]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    if values.len() > 4096 || values.iter().any(|value| !ids.insert(value.endpoint_id)) {
        return Err("export authorizations exceed 4096 entries or repeat an identity".into());
    }
    Ok(())
}
