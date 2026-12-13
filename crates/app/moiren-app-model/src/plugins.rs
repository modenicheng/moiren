//! The persisted half of a plugin binding. The plugin library, scan runtime
//! and descriptor resolution stay with the application service; only the
//! project-document value lives here.

use serde::{Deserialize, Serialize};

/// The project's stable plugin ID and optional saved state or factory preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginAssignment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_program: Option<u32>,
}
