use super::*;

/// The unset-preference recording directory: `<home>/Music/Moiren`, falling
/// back to the temp directory when no home can be resolved.
pub(crate) fn default_recording_directory() -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    home.map(|home| std::path::PathBuf::from(home).join("Music").join("Moiren"))
        .unwrap_or_else(std::env::temp_dir)
}

#[derive(Default)]
struct PreferenceWriteCompletion {
    result: Option<Result<(), String>>,
    waiter: Option<std::task::Waker>,
}

impl StudioShell {
    /// Where recordings land when no directory preference is set: the user's
    /// Music folder under a Moiren subdirectory. Resolved at click time so a
    /// preference change applies to the very next start without any sync.
    /// The format applied to the next recording start, mirroring the
    /// directory preference above.
    pub(crate) fn recording_format(&self) -> crate::service::RecordingFormat {
        self.preferences.values.recording_format
    }

    /// MP3 knobs applied to the next MP3 recording start.
    pub(crate) fn recording_mp3(&self) -> moiren_engine::recorder::Mp3Encoding {
        self.preferences.values.recording_mp3
    }

    /// FLAC knobs applied to the next FLAC recording start.
    pub(crate) fn recording_flac(&self) -> moiren_engine::recorder::FlacEncoding {
        self.preferences.values.recording_flac
    }

    pub(crate) fn recording_output_directory(&self) -> std::path::PathBuf {
        self.preferences
            .values
            .recording_directory
            .clone()
            .unwrap_or_else(default_recording_directory)
    }

    pub(crate) fn sync_recording_preview(&self, cx: &Context<Self>) {
        let directory = self.recording_output_directory();
        let _ = self.state.read(cx).handle.try_request(
            crate::service::AppRequest::SetRecordingPreviewDirectory(directory),
        );
    }

    pub(crate) fn remaining_recording_secs(
        &self,
        snapshot: &crate::service::AppSnapshot,
        session: Option<&crate::service::RecordingSnapshot>,
        channels: usize,
    ) -> Option<u64> {
        use crate::service::RecordingPhase;
        if let Some(session) = session {
            match session.phase {
                RecordingPhase::Recording | RecordingPhase::Paused | RecordingPhase::Rebinding => {
                    return session.remaining_secs;
                }
                RecordingPhase::Stopping => return None,
                RecordingPhase::Finished | RecordingPhase::Failed => {}
            }
        }
        let preview = snapshot.recording_preview.as_ref()?;
        let settings = snapshot
            .active_audio_settings
            .as_ref()
            .unwrap_or(&snapshot.audio_settings);
        preview.estimate(
            &self.recording_output_directory(),
            self.recording_format(),
            self.recording_mp3(),
            settings.processing.sample_rate,
            channels,
        )
    }

    /// Pick a new recording output directory and persist it quietly. The
    /// dialog is the platform folder picker; cancellation changes nothing.
    pub(crate) fn change_recording_directory(&mut self, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Choose the recording output directory").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |shell, cx| {
                    shell.preferences.values.recording_directory = Some(path);
                    shell.sync_recording_preview(cx);
                    shell.save_preferences_quiet(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Serialize preference writes so rapid profile/density actions cannot let
    /// an older background write overwrite the user's latest choice.
    pub(crate) fn save_preferences(&mut self, cx: &mut Context<Self>) {
        self.save_preferences_inner(cx, true);
    }

    /// Persists preferences without displacing user-facing feedback: for
    /// bookkeeping writes such as remembering the last project file.
    pub(crate) fn save_preferences_quiet(&mut self, cx: &mut Context<Self>) {
        self.save_preferences_inner(cx, false);
    }

    pub(crate) fn sync_plugin_scan_preferences(&mut self, cx: &mut Context<Self>) {
        let config = self.state.read(cx).snapshot.plugin_scan_config.clone();
        if self.preferences.mirror_plugin_scan_config(&config) {
            self.save_preferences_with_feedback(cx, false, true);
        }
    }

    fn save_preferences_inner(&mut self, cx: &mut Context<Self>, report: bool) {
        self.save_preferences_with_feedback(cx, report, false);
    }

    fn save_preferences_with_feedback(
        &mut self,
        cx: &mut Context<Self>,
        report: bool,
        plugin_change: bool,
    ) {
        let Some((revision, completion)) = self
            .preferences
            .queue_write(cx.background_executor(), plugin_change)
        else {
            if report {
                self.project_io.message = Some(project::ProjectMessage::Persisted(
                    crate::project::PersistenceError::ConfigurationDirectoryUnavailable.into(),
                ));
            }
            return;
        };
        // Presentation watches completion independently. Shutdown only owns the
        // background chain and can finish it after foreground tasks stop running.
        let quitting = self.preferences.quitting.clone();
        cx.spawn(async move |this, cx| {
            let result = completion.await;
            if quitting.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let _ = this.update(cx, |shell, cx| {
                shell.finish_settings_write(revision, &result);
                if report && shell.preferences.save_revision == revision {
                    shell.project_io.message = Some(match result {
                        Ok(()) => project::ProjectMessage::PreferencesSaved,
                        Err(cause) => project::ProjectMessage::PreferencesSaveFailed { cause },
                    });
                }
                cx.notify();
            });
        })
        .detach();
        if report {
            self.project_io.message = Some(project::ProjectMessage::PreferencesSaveQueued);
        }
    }
}

impl crate::ui::shell::preferences::PreferenceStore {
    pub(crate) fn sync_closed_plugin_scan_preferences(
        &mut self,
        config: &std::sync::Arc<crate::service::PluginScanConfig>,
        executor: &BackgroundExecutor,
    ) {
        if self.mirror_plugin_scan_config(config) {
            let _ = self.queue_write(executor, true);
        }
    }

    fn queue_write(
        &mut self,
        executor: &BackgroundExecutor,
        plugin_change: bool,
    ) -> Option<(u64, impl Future<Output = Result<(), String>> + use<>)> {
        let Some(path) = self.path.clone() else {
            if plugin_change {
                self.plugin_write
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .error = Some(
                    crate::ui::shell::preferences::PluginPreferenceError::DirectoryUnavailable,
                );
            }
            return None;
        };
        let previous = self.save.take();
        let preferences = self.values.clone();
        self.save_revision = self
            .save_revision
            .checked_add(1)
            .expect("preference save revision exhausted");
        let revision = self.save_revision;
        let plugin_write = self.plugin_write.clone();
        if plugin_change {
            plugin_write
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pending_revision = Some(revision);
        }
        let completion =
            std::sync::Arc::new(std::sync::Mutex::new(PreferenceWriteCompletion::default()));
        let publish = completion.clone();
        self.save = Some(executor.spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = crate::project::save_preferences_at(path, &preferences)
                .map_err(|error| error.to_string());
            if let Err(error) = &result {
                log::warn!(target: "moiren::ui", "Moiren preferences: {error}");
            }
            plugin_write
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .finish(revision, &result);
            let waiter = {
                let mut completion = publish.lock().unwrap_or_else(|p| p.into_inner());
                completion.result = Some(result);
                completion.waiter.take()
            };
            if let Some(waiter) = waiter {
                waiter.wake();
            }
        }));
        Some((
            revision,
            std::future::poll_fn(move |cx| {
                let mut completion = completion.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(result) = completion.result.take() {
                    std::task::Poll::Ready(result)
                } else {
                    completion.waiter = Some(cx.waker().clone());
                    std::task::Poll::Pending
                }
            }),
        ))
    }
}
