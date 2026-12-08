use super::model::{DraftFeedback, Pending};
use super::*;
use crate::ui::state::UiFailure;

impl StudioShell {
    pub(super) fn apply_audio_settings(&mut self, editor: Editor, cx: &mut Context<Self>) {
        if self.settings.editor.busy() || self.audio_draft_dirty(editor) {
            return;
        }
        let state = self.state.read(cx);
        if state.pending_request
            || state.snapshot.graph.pending_revision.is_some()
            || matches!(
                state.snapshot.phase,
                SessionPhase::Starting
                    | SessionPhase::Stopping
                    | SessionPhase::Exiting
                    | SessionPhase::Exited
            )
        {
            return;
        }
        if self.buffer_submission(editor, cx).is_some() {
            self.state
                .update(cx, |state, _| state.dispatch(AppRequest::ApplyGraph));
        }
    }

    pub(super) fn discard_audio_settings(&mut self, editor: Editor, cx: &mut Context<Self>) {
        let mut fresh = self.current_settings_draft(cx);
        fresh.revision = self.settings.editor.draft(editor).revision.wrapping_add(1);
        *self.settings.editor.draft_mut(editor) = fresh;
        self.refresh_buffer_probe(cx);
        cx.notify();
    }

    pub(crate) fn save_audio_settings(&mut self, editor: Editor, cx: &mut Context<Self>) {
        if self.settings.editor.busy()
            || matches!(
                self.state.read(cx).snapshot.phase,
                SessionPhase::Exiting | SessionPhase::Exited
            )
        {
            return;
        }
        let Some(parsed) = self.buffer_submission(editor, cx) else {
            return;
        };
        let buffer_targets = self.buffer_targets(editor);
        let draft = self.settings.editor.draft_mut(editor);
        draft.changed();
        if self.preferences.path.is_none() {
            draft.feedback = Some(DraftFeedback::PreferencesDirUnavailable);
            cx.notify();
            return;
        }
        let snapshot = &self.state.read(cx).snapshot;
        let submitted = match parsed.submission(&snapshot.audio_settings, snapshot.latency_profile)
        {
            Ok(submitted) => submitted,
            Err(feedback) => {
                draft.feedback = Some(feedback);
                cx.notify();
                return;
            }
        };
        if let Err(error) = submitted.audio.validate() {
            draft.feedback = Some(DraftFeedback::ValidateInvalid { error });
            cx.notify();
            return;
        }
        let result = self.state.update(cx, |state, _| {
            state.try_dispatch(AppRequest::SetAudioConfiguration {
                settings: submitted.audio.clone(),
                profile: submitted.profile,
            })
        });
        match result {
            Ok(request) => {
                draft.pending = Some(Pending::Acceptance {
                    request,
                    submitted,
                    buffer_targets,
                });
                draft.feedback = Some(DraftFeedback::SavingRequested);
            }
            Err(error) => {
                draft.feedback = Some(DraftFeedback::SaveDispatchFailed {
                    failure: UiFailure::Dispatch(error),
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn finish_settings_save(&mut self, cx: &mut Context<Self>) {
        for editor in [Editor::Global, Editor::Device] {
            let draft = self.settings.editor.draft_mut(editor);
            let Some(Pending::Acceptance {
                request,
                submitted,
                buffer_targets,
            }) = draft.pending.as_ref()
            else {
                continue;
            };
            let snapshot = &self.state.read(cx).snapshot;
            if snapshot.consumed_request_id < *request {
                continue;
            }
            if snapshot.audio_settings != submitted.audio
                || snapshot.latency_profile != submitted.profile
            {
                draft.pending = None;
                draft.feedback = Some(DraftFeedback::Rejected);
                draft.revision += 1;
                continue;
            }
            self.preferences.values.audio = submitted.audio.clone();
            self.preferences.values.latency_profile = submitted.profile;
            draft.audio = submitted.audio.clone();
            draft.profile = submitted.profile;
            draft.buffers.clear(buffer_targets);
            draft.revision += 1;
            self.save_preferences(cx);
            self.settings.editor.draft_mut(editor).pending = Some(Pending::Write {
                revision: self.preferences.save_revision,
            });
        }
    }

    pub(super) fn finish_settings_write(&mut self, revision: u64, result: &Result<(), String>) {
        for editor in [Editor::Global, Editor::Device] {
            let draft = self.settings.editor.draft_mut(editor);
            if matches!(draft.pending, Some(Pending::Write { revision: writing }) if writing == revision)
            {
                match result {
                    Ok(()) => draft.committed(),
                    Err(cause) => {
                        draft.pending = None;
                        draft.revision += 1;
                        draft.feedback = Some(DraftFeedback::PreferencesSaveFailed {
                            cause: cause.clone(),
                        });
                    }
                }
            }
        }
    }
}
