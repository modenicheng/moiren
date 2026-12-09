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
    preferences_path: Option<PathBuf>,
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

    pub fn into_context(self) -> Result<crate::service::ServiceContext, String> {
        self.preferences
            .validate()
            .map_err(|error| error.to_string())?;
        let mut context = context_with_preferences(&self.preferences)?;
        context.restore_plugin_scan(
            self.preferences.plugin_scan_config(),
            self.preferences_path.as_deref(),
        );
        if let Some(project) = self.project {
            context.load_project(project)?;
        }
        Ok(context)
    }
}

fn context_with_preferences(
    preferences: &AppPreferences,
) -> Result<crate::service::ServiceContext, String> {
    let mut context = crate::service::ServiceContext::with_settings(
        preferences.audio.clone(),
        preferences.latency_profile,
    );
    context
        .exports
        .set_authorizations(&preferences.export_authorizations)?;
    Ok(context)
}

/// The settings the service and window actually started with. Write paths
/// are withheld for unreadable files so later UI actions cannot replace them.
#[derive(Clone)]
pub(crate) struct DesktopPreferences {
    pub preferences: AppPreferences,
    pub preferences_path: Option<PathBuf>,
    pub autosave_path: Option<PathBuf>,
    pub recovery: Option<String>,
}

#[cfg(any(windows, test))]
impl DesktopPreferences {
    pub(crate) fn load(
        path: Result<PathBuf, PersistenceError>,
    ) -> (crate::service::ServiceContext, Self) {
        let path = match path {
            Ok(path) => path,
            Err(error) => return Self::fallback(error),
        };
        let mut preferences = match load_preferences_at(&path) {
            Ok(preferences) => preferences,
            Err(error) => return Self::fallback(error),
        };
        let mut context = match context_with_preferences(&preferences) {
            Ok(context) => context,
            Err(error) => return Self::fallback(format!("{}: {error}", path.display())),
        };
        let mut autosave_path = Some(autosave_at_preferences(&path));
        let mut recovery = None;
        let slot = autosave_path.as_ref().expect("configured recovery slot");
        match Self::restore(&mut context, slot) {
            Ok(()) => {}
            Err(error) if missing(&error) => {}
            Err(error) => {
                recovery = Some(error.to_string());
                autosave_path = None;
            }
        }
        if context.loaded_project.is_none()
            && preferences.restore_last_project
            && let Some(last) = preferences.last_project_path.as_ref()
            && let Err(error) = Self::restore(&mut context, last)
        {
            recovery = Some(match recovery {
                Some(previous) => format!(
                    "{previous}
{error}"
                ),
                None => error.to_string(),
            });
            // A later Save from the default workspace must prompt for a path.
            preferences.last_project_path = None;
        }
        context.restore_assigned_plugins(preferences.plugin_scan_config(), &path);
        (
            context,
            Self {
                preferences,
                preferences_path: Some(path),
                autosave_path,
                recovery,
            },
        )
    }

    fn restore(
        context: &mut crate::service::ServiceContext,
        path: &Path,
    ) -> Result<(), PersistenceError> {
        let document = load_project(path)?;
        context
            .load_project(document)
            .map_err(|error| PersistenceError::invalid(path.display().to_string(), error))
    }

    fn fallback(error: impl std::fmt::Display) -> (crate::service::ServiceContext, Self) {
        (
            crate::service::ServiceContext::default(),
            Self {
                preferences: AppPreferences::default(),
                preferences_path: None,
                autosave_path: None,
                recovery: Some(error.to_string()),
            },
        )
    }
}

#[cfg(any(windows, test))]
fn missing(error: &PersistenceError) -> bool {
    matches!(error, PersistenceError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
}
