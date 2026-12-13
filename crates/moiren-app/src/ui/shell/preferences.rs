//! The Preferences group of StudioShell state (design 20 §4): the live
//! preference values plus the quiet-save machinery that persists them.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

use gpui_kit::*;
use moiren_i18n::t;

use crate::{project::AppPreferences, service::PluginScanConfig};

#[derive(Default)]
pub(crate) struct PreferenceStore {
    pub(crate) values: AppPreferences,
    pub(crate) path: Option<PathBuf>,
    pub(crate) save: Option<Task<()>>,
    pub(crate) save_revision: u64,
    /// The last reported preferences write, kept off the project status line:
    /// Settings renders it under its own row, while the Project popover and
    /// the recovery banner only speak for the project file (D10).
    pub(crate) message: Option<PreferenceMessage>,
    pub(crate) quitting: Arc<AtomicBool>,
    pub(crate) plugin_write: Arc<Mutex<PluginPreferenceWrite>>,
    seen_plugin_config: Option<Arc<PluginScanConfig>>,
}

/// A preferences write's typed outcome, translated at paint. It never rides
/// [`super::project::ProjectIo`]: saving preferences is not a project event,
/// even though both surfaces live in the Settings footer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PreferenceMessage {
    /// The background write finished.
    Saved,
    /// The write is queued behind the serial preference writer.
    Queued,
    /// The write failed; `cause` is the persistence layer's Display prose.
    Failed { cause: String },
    /// No configuration directory could be resolved, so nothing was written.
    DirectoryUnavailable,
}

impl PreferenceMessage {
    pub(crate) fn text(&self) -> String {
        self.text_in(&rust_i18n::locale())
    }

    /// [`text`] under an explicit locale — the locale-flip test's seam, so
    /// parallel tests never touch the process-global locale.
    pub(super) fn text_in(&self, locale: &str) -> String {
        match self {
            Self::Saved => t!("Preferences saved", locale = locale).to_string(),
            Self::Queued => t!("Preferences save queued", locale = locale).to_string(),
            Self::Failed { cause } => t!(
                "Could not save preferences: %{error}",
                locale = locale,
                error = cause
            )
            .to_string(),
            Self::DirectoryUnavailable => t!(
                "User configuration directory is unavailable",
                locale = locale
            )
            .to_string(),
        }
    }
}

impl PreferenceStore {
    pub(super) fn new(values: AppPreferences, path: Option<PathBuf>) -> Self {
        Self {
            values,
            path,
            ..Self::default()
        }
    }

    pub(crate) fn mirror_plugin_scan_config(&mut self, config: &Arc<PluginScanConfig>) -> bool {
        if self
            .seen_plugin_config
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, config))
        {
            return false;
        }
        self.seen_plugin_config = Some(config.clone());
        if self.values.use_default_plugin_folders == config.use_default_folders
            && self.values.plugin_folders == config.folders
            && self.values.plugin_files == config.files
        {
            return false;
        }
        self.values.set_plugin_scan_config(config);
        true
    }

    pub(crate) fn plugin_save_error(&self) -> Option<String> {
        let write = self.plugin_write.lock().unwrap_or_else(|p| p.into_inner());
        write.error.as_ref().map(|error| match error {
            PluginPreferenceError::DirectoryUnavailable => {
                t!("User configuration directory is unavailable").into_owned()
            }
            PluginPreferenceError::Write(error) => error.clone(),
        })
    }
}

pub(crate) enum PluginPreferenceError {
    DirectoryUnavailable,
    Write(String),
}

/// The serial writer can finish while the main window is closed. Any later
/// preference write includes the current plugin paths and can clear a failure.
#[derive(Default)]
pub(crate) struct PluginPreferenceWrite {
    pub(crate) pending_revision: Option<u64>,
    pub(crate) error: Option<PluginPreferenceError>,
}

impl PluginPreferenceWrite {
    pub(crate) fn finish(&mut self, revision: u64, result: &Result<(), String>) {
        if self
            .pending_revision
            .is_some_and(|pending| pending <= revision)
        {
            self.error = result
                .as_ref()
                .err()
                .cloned()
                .map(PluginPreferenceError::Write);
            if result.is_ok() {
                self.pending_revision = None;
            }
        }
    }
}
