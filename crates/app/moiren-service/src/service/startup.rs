// The desktop launch recovery below is Windows-only (plus tests); its path and
// project imports follow the same condition so other targets stay warning-free.
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

use super::{AudioBackend, DeviceCatalog, InputSelection, ServiceContext, SessionSpec};
use moiren_project::{AppPreferences, StartupDocuments};
#[cfg(any(windows, test))]
use moiren_project::{
    DesktopPreferences, PersistenceError, autosave_at_preferences, cleanup_orphan_temp_files,
    load_preferences_at, load_project,
};

/// WASAPI owns system defaults; ASIO has no safe default driver binding in the
/// preferences, so automatic startup remains idle until a stable driver row is
/// selected explicitly.
pub(super) fn default_session_for_backend(
    catalog: &DeviceCatalog,
    backend: AudioBackend,
) -> Option<SessionSpec> {
    if backend == AudioBackend::Asio {
        return None;
    }
    let input = catalog.default_input_endpoint_id.as_ref()?;
    let output = catalog.default_output_endpoint_id.as_ref()?;
    if catalog
        .vad_endpoints
        .values()
        .any(|id| id == input || id == output)
    {
        return None;
    }
    if !catalog.inputs.iter().any(|row| row.endpoint_id == *input)
        || !catalog.outputs.iter().any(|row| row.endpoint_id == *output)
    {
        return None;
    }
    let spec = SessionSpec {
        source: InputSelection::Physical {
            endpoint_id: input.clone(),
        },
        output_endpoint_id: output.clone(),
        gain: 0.0,
        pan: 0.0,
        max_block_frames: 256,
    };
    spec.validate().ok()?;
    Some(spec)
}

/// Assemble the initial service context from persisted startup intent: the
/// validated preferences seed audio settings, the latency profile and export
/// authorizations, then the plugin cache and the candidate project restore
/// into the context. The service owns this assembly; the project layer only
/// carries the loaded data. Public so feature-gated examples (the VAD
/// integration probe) can assemble a context without the project layer
/// reaching back into the service.
pub fn context_from_startup_documents(startup: StartupDocuments) -> Result<ServiceContext, String> {
    startup
        .preferences
        .validate()
        .map_err(|error| error.to_string())?;
    let mut context = context_with_preferences(&startup.preferences)?;
    context.restore_plugin_scan(
        startup.preferences.plugin_scan_config(),
        startup.preferences_path.as_deref(),
    );
    if let Some(project) = startup.project {
        context.load_project(project)?;
    }
    Ok(context)
}

fn context_with_preferences(preferences: &AppPreferences) -> Result<ServiceContext, String> {
    let mut context =
        ServiceContext::with_settings(preferences.audio.clone(), preferences.latency_profile);
    context
        .exports
        .set_authorizations(&preferences.export_authorizations)?;
    Ok(context)
}

/// Desktop launch recovery: build the service context from the preferences
/// file, then restore the autosave and (if enabled) the last saved project
/// into it. Read/write paths stay on the returned [`DesktopPreferences`].
#[cfg(any(windows, test))]
pub(crate) fn load_desktop_preferences(
    path: Result<PathBuf, PersistenceError>,
) -> (ServiceContext, DesktopPreferences) {
    let path = match path {
        Ok(path) => path,
        Err(error) => return fallback(error),
    };
    if let Some(parent) = path.parent() {
        let _ = cleanup_orphan_temp_files(parent, super::process_probe::is_running);
    }
    let mut preferences = match load_preferences_at(&path) {
        Ok(preferences) => preferences,
        Err(error) => return fallback(error),
    };
    let mut context = match context_with_preferences(&preferences) {
        Ok(context) => context,
        Err(error) => return fallback(format!("{}: {error}", path.display())),
    };
    let mut autosave_path = Some(autosave_at_preferences(&path));
    let mut corrupt_autosave_path = None;
    let mut recovery = None;
    let slot = autosave_path.as_ref().expect("configured recovery slot");
    match restore(&mut context, slot) {
        Ok(()) => {}
        Err(error) if missing(&error) => {}
        Err(error) => {
            recovery = Some(error.to_string());
            corrupt_autosave_path = autosave_path.take();
        }
    }
    if context.loaded_project.is_none()
        && preferences.restore_last_project
        && let Some(last) = preferences.last_project_path.as_ref()
        && let Err(error) = restore(&mut context, last)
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
        DesktopPreferences {
            preferences,
            preferences_path: Some(path),
            autosave_path,
            corrupt_autosave_path,
            recovery,
        },
    )
}

#[cfg(any(windows, test))]
fn restore(context: &mut ServiceContext, path: &Path) -> Result<(), PersistenceError> {
    let document = load_project(path)?;
    context
        .load_project(document)
        .map_err(|error| PersistenceError::invalid(path.display().to_string(), error))
}

#[cfg(any(windows, test))]
fn fallback(error: impl std::fmt::Display) -> (ServiceContext, DesktopPreferences) {
    (
        ServiceContext::default(),
        DesktopPreferences {
            preferences: AppPreferences::default(),
            preferences_path: None,
            autosave_path: None,
            corrupt_autosave_path: None,
            recovery: Some(error.to_string()),
        },
    )
}

#[cfg(any(windows, test))]
fn missing(error: &PersistenceError) -> bool {
    matches!(error, PersistenceError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::DeviceRow;

    fn fixture() -> DeviceCatalog {
        DeviceCatalog {
            inputs: vec![DeviceRow {
                endpoint_id: "input".into(),
                name: "input".into(),
            }],
            outputs: vec![DeviceRow {
                endpoint_id: "output".into(),
                name: "output".into(),
            }],
            default_input_endpoint_id: Some("input".into()),
            default_output_endpoint_id: Some("output".into()),
            ..Default::default()
        }
    }

    #[test]
    fn default_session_is_muted_and_follows_the_default_endpoints() {
        let session = default_session_for_backend(&fixture(), AudioBackend::Wasapi).unwrap();
        assert_eq!(session.gain, 0.0);
        assert_eq!(session.pan, 0.0);
        assert_eq!(
            session.source,
            InputSelection::Physical {
                endpoint_id: "input".into()
            }
        );
    }

    #[test]
    fn asio_never_uses_wasapi_defaults_for_automatic_startup() {
        assert!(default_session_for_backend(&fixture(), AudioBackend::Asio).is_none());
        assert!(default_session_for_backend(&fixture(), AudioBackend::Wasapi).is_some());
    }

    #[test]
    fn owned_vad_defaults_never_enter_the_physical_startup_path() {
        for endpoint in ["input", "output"] {
            let mut catalog = fixture();
            catalog.vad_endpoints.insert(
                moiren_engine::node::VirtualEndpointId::from_bytes([0x42; 16]),
                endpoint.into(),
            );
            assert!(default_session_for_backend(&catalog, AudioBackend::Wasapi).is_none());
        }
    }

    #[test]
    fn missing_or_stale_defaults_never_choose_an_arbitrary_device() {
        let mut catalog = fixture();
        catalog.default_input_endpoint_id = None;
        assert!(default_session_for_backend(&catalog, AudioBackend::Wasapi).is_none());
        catalog.default_input_endpoint_id = Some("vanished".into());
        assert!(default_session_for_backend(&catalog, AudioBackend::Wasapi).is_none());
        catalog.default_input_endpoint_id = Some("input".into());
        catalog.default_output_endpoint_id = Some("vanished".into());
        assert!(default_session_for_backend(&catalog, AudioBackend::Wasapi).is_none());
        catalog.default_output_endpoint_id = Some("output".into());
        catalog.outputs.clear();
        assert!(default_session_for_backend(&catalog, AudioBackend::Wasapi).is_none());
    }
}
