use std::path::{Path, PathBuf};

use super::{
    AppPreferences, PersistenceError, ProjectDocument, autosave_at_preferences, load_autosave_at,
    load_preferences_at, load_project, preferences_path,
};

/// All persisted intent is loaded and checked before any service/backend exists.
/// Callers may inspect errors without creating, enumerating or opening resources.
#[derive(Debug, Clone)]
pub struct StartupDocuments {
    pub preferences: AppPreferences,
    pub project: Option<ProjectDocument>,
    pub preferences_path: Option<PathBuf>,
}

impl StartupDocuments {
    pub fn new(preferences: AppPreferences, project: Option<ProjectDocument>) -> Self {
        Self {
            preferences,
            project,
            preferences_path: None,
        }
    }

    pub fn load() -> Result<Self, PersistenceError> {
        Self::load_at(preferences_path()?)
    }

    pub fn load_at(path: impl AsRef<Path>) -> Result<Self, PersistenceError> {
        let preferences = load_preferences_at(&path)?;
        // The autosave is the most recent editing state, so it outranks the
        // last explicitly saved project; only a missing or unusable autosave
        // falls back to it.
        let project =
            if let Some(autosave) = load_autosave_at(autosave_at_preferences(path.as_ref())) {
                Some(autosave)
            } else if preferences.restore_last_project {
                preferences
                    .last_project_path
                    .as_ref()
                    .map(load_project)
                    .transpose()?
            } else {
                None
            };
        Ok(Self {
            preferences,
            project,
            preferences_path: Some(path.as_ref().to_path_buf()),
        })
    }
}

/// The settings the service and window actually started with. Write paths
/// are withheld for unreadable files so later UI actions cannot replace them.
#[derive(Clone)]
pub struct DesktopPreferences {
    pub preferences: AppPreferences,
    pub preferences_path: Option<PathBuf>,
    pub autosave_path: Option<PathBuf>,
    /// Preserved path of an unreadable autosave so the user's explicit
    /// "Continue in workspace" action can quarantine it and re-enable
    /// autosave for the session.
    pub corrupt_autosave_path: Option<PathBuf>,
    pub recovery: Option<String>,
}
