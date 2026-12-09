use rust_i18n::t;

use super::buffer::{BufferEdits, BufferInputs, BufferProbe};

use super::*;
use crate::service::{AudioLatencyProfile, RequestId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Editor {
    Global,
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Direction {
    Input,
    Output,
}

/// Which stream a set of controls edits: the global defaults, or one
/// device's override. Carried by `stream_editor`, the dropdown triggers and
/// the open value menu so a menu keeps editing the stream it was opened for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StreamTarget {
    pub direction: Direction,
    pub device: Option<String>,
}

impl StreamTarget {
    /// The stream as it would run: the device override when one exists, the
    /// defaults otherwise. Owned because `effective_*` copies overrides out.
    pub(crate) fn stream(&self, audio: &AudioSettings) -> StreamSettings {
        match (&self.device, self.direction) {
            (Some(id), Direction::Input) => audio.effective_input(id),
            (Some(id), Direction::Output) => audio.effective_output(id),
            (None, Direction::Input) => audio.input,
            (None, Direction::Output) => audio.output,
        }
    }

    pub(crate) fn stream_mut<'a>(&self, draft: &'a mut Draft) -> &'a mut StreamSettings {
        match &self.device {
            Some(id) => device_stream_mut(&mut draft.audio, self.direction, id),
            None => match self.direction {
                Direction::Input => &mut draft.audio.input,
                Direction::Output => &mut draft.audio.output,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Audio,
    Interface,
    Plugins,
    Diagnostics,
}

#[derive(Clone)]
pub(crate) struct Draft {
    pub audio: AudioSettings,
    pub(super) buffers: BufferEdits,
    pub profile: AudioLatencyProfile,
    original: (AudioSettings, AudioLatencyProfile),
    /// The draft's status line payload (design 21 §4): stored typed and
    /// locale-free, translated at paint by [`feedback_text`]. One field
    /// serves both the failure prose and the progress notes the old
    /// `error`/`message` string pair froze — the two never coexisted, and
    /// error-ness is a property of the variant ([`DraftFeedback::is_error`]).
    pub feedback: Option<DraftFeedback>,
    pub pending: Option<Pending>,
    /// Edit revision for the cached-panel keys (issues #117/#118): the
    /// Devices and Inspector panels render draft-derived content, but
    /// keying the draft by value would clone (and compare) a whole
    /// `AudioSettings` — the override maps make `PartialEq` a full-value
    /// walk — on every owner notification. Every draft-mutating method
    /// bumps this counter (`changed`, `committed`, and the whole-draft
    /// replacement in `inspect_device`, which carries the successor); the
    /// keys compare the u64. Smallest correct option: no Arc wraps the
    /// draft, so `PublishRef` identity was not available. Deliberately
    /// excluded from [`PartialEq`] — content equality still drives
    /// `SettingsKey`, and a bump without a content change is one harmless
    /// extra rebuild, never staleness.
    pub revision: u64,
}

impl PartialEq for Draft {
    fn eq(&self, other: &Self) -> bool {
        self.audio == other.audio
            && self.buffers == other.buffers
            && self.profile == other.profile
            && self.original == other.original
            && self.feedback == other.feedback
            && self.pending.is_some() == other.pending.is_some()
    }
}

#[derive(Clone)]
pub(crate) enum Pending {
    Acceptance {
        request: RequestId,
        submitted: Submission,
        buffer_targets: Vec<StreamTarget>,
    },
    Write {
        revision: u64,
    },
}

#[derive(Clone)]
pub(crate) struct Submission {
    pub audio: AudioSettings,
    pub profile: AudioLatencyProfile,
}

/// The settings draft's status payload (design 21 §4): [`Draft`] stores what
/// happened — typed and locale-free — and the paint sites translate it
/// through [`feedback_text`] with the current locale, so a language switch
/// relabels a stored status on the next repaint instead of freezing it.
/// Closed sets (`UiFailure`, [`AudioConfigError`]) are stored whole; the
/// device ids in [`Domain`] stay raw data; free-form service prose rides as
/// diagnostic data inside typed variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DraftFeedback {
    /// The settings were committed; they take effect at the next start.
    Saved,
    /// The save request is in flight.
    SavingRequested,
    /// The user configuration directory is unavailable; the draft is kept.
    PreferencesDirUnavailable,
    /// The service accepted the request but kept its previous settings and
    /// reported no diagnostic.
    Rejected,
    /// The settings-save dispatch was declined outright; the failure is the
    /// typed service refusal and the wrapper sentence is chosen at paint.
    SaveDispatchFailed {
        failure: crate::ui::state::UiFailure,
    },
    /// A value changed elsewhere while editing; `domain` names the
    /// conflicting field and its label composes at paint.
    DomainChanged { domain: Domain },
    /// The submitted settings failed validation; the closed
    /// [`AudioConfigError`] set is stored whole and translated at paint.
    ValidateInvalid {
        error: crate::service::AudioConfigError,
    },
    /// The background preferences write failed; `cause` is the persistence
    /// prose (diagnostic data).
    PreferencesSaveFailed { cause: String },
}

impl DraftFeedback {
    /// Whether this status is a failure: danger-colored in the footer and
    /// draft-keeping for `dirty` (Save/Discard stay enabled), exactly where
    /// the old `error`/`message` field split decided it.
    pub(crate) fn is_error(&self) -> bool {
        !matches!(self, Self::Saved | Self::SavingRequested)
    }
}

/// The saved domain a conflicting edit touches; free of rendered labels so
/// the footer composes its own locale's wording at paint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Domain {
    Backend,
    Processing,
    LatencyPolicy,
    InputDefaults,
    OutputDefaults,
    /// A device id as raw data, never a pre-rendered label.
    InputOverride(String),
    OutputOverride(String),
}

/// Paint-time translation of the stored status: one literal `t!` sentence
/// per case, payloads interpolated as data, reading the process locale like
/// every other `t!` paint site.
pub(crate) fn feedback_text(feedback: &DraftFeedback) -> String {
    feedback_text_in(feedback, &rust_i18n::locale())
}

/// [`feedback_text`] under an explicit locale — the locale-flip test's seam,
/// so parallel tests never touch the process-global locale.
pub(super) fn feedback_text_in(feedback: &DraftFeedback, locale: &str) -> String {
    match feedback {
        DraftFeedback::Saved => {
            t!("Saved. Audio settings apply on the next start.", locale = locale).to_string()
        }
        DraftFeedback::SavingRequested => {
            t!("Saving requested settings...", locale = locale).to_string()
        }
        DraftFeedback::PreferencesDirUnavailable => t!(
            "User configuration directory is unavailable. Your draft is retained.",
            locale = locale
        )
        .to_string(),
        DraftFeedback::Rejected => t!("Audio settings were rejected.", locale = locale).to_string(),
        DraftFeedback::SaveDispatchFailed { failure } => t!(
            "Could not save audio settings: %{error}",
            locale = locale,
            error = crate::ui::presentation::failure_text_in(failure, locale)
        )
        .to_string(),
        DraftFeedback::DomainChanged { domain } => t!(
            "%{label} changed elsewhere. Your draft is retained. Discard changes to reload the saved settings.",
            locale = locale,
            label = domain_label(domain, locale)
        )
        .to_string(),
        DraftFeedback::ValidateInvalid { error } => t!(error.to_string(), locale = locale).to_string(),
        DraftFeedback::PreferencesSaveFailed { cause } => t!(
            "Could not save preferences: %{error}",
            locale = locale,
            error = cause
        )
        .to_string(),
    }
}

/// The conflicting domain's display label, translated at paint; the override
/// cases compose the shared "%{label} override for %{id}" shape with the
/// device id as data.
fn domain_label(domain: &Domain, locale: &str) -> String {
    match domain {
        Domain::Backend => {
            t!("Bind Windows default devices at startup", locale = locale).to_string()
        }
        Domain::Processing => t!("Processing", locale = locale).to_string(),
        Domain::LatencyPolicy => t!("Device buffer policy", locale = locale).to_string(),
        Domain::InputDefaults => t!("Input defaults", locale = locale).to_string(),
        Domain::OutputDefaults => t!("Output defaults", locale = locale).to_string(),
        Domain::InputOverride(id) => t!(
            "%{label} override for %{id}",
            locale = locale,
            label = t!("Input", locale = locale),
            id = id
        )
        .to_string(),
        Domain::OutputOverride(id) => t!(
            "%{label} override for %{id}",
            locale = locale,
            label = t!("Output", locale = locale),
            id = id
        )
        .to_string(),
    }
}

impl Draft {
    pub fn new(audio: AudioSettings, profile: AudioLatencyProfile) -> Self {
        Self {
            original: (audio.clone(), profile),
            audio,
            buffers: BufferEdits::default(),
            profile,
            feedback: None,
            pending: None,
            revision: 0,
        }
    }

    pub fn dirty(&self) -> bool {
        self.feedback.as_ref().is_some_and(DraftFeedback::is_error)
            || self.audio != self.original.0
            || self.profile != self.original.1
    }

    /// Marks the draft user-edited. Every interactive write (segmented
    /// choices, value-menu items, the Override/Use-defaults buttons, the
    /// save entry point) funnels through here right after mutating, so the
    /// revision bump rides the one call they already share.
    pub fn changed(&mut self) {
        self.revision += 1;
        self.feedback = None;
    }

    pub fn committed(&mut self) {
        self.revision += 1;
        self.original = (self.audio.clone(), self.profile);
        self.pending = None;
        self.feedback = Some(DraftFeedback::Saved);
    }

    pub(super) fn submission(
        &self,
        current: &AudioSettings,
        profile: AudioLatencyProfile,
    ) -> Result<Submission, DraftFeedback> {
        Ok(Submission {
            audio: rebase_audio(&self.original.0, &self.audio, current)?,
            profile: merge_value(
                self.original.1,
                self.profile,
                profile,
                Domain::LatencyPolicy,
            )?,
        })
    }
}

/// Merge one domain. The error carries the conflicting domain as data; the
/// footer composes its label at paint ([`domain_label`]).
fn merge_value<T: PartialEq>(
    original: T,
    edited: T,
    current: T,
    domain: Domain,
) -> Result<T, DraftFeedback> {
    if edited == original {
        Ok(current)
    } else if current == original || current == edited {
        Ok(edited)
    } else {
        Err(DraftFeedback::DomainChanged { domain })
    }
}

/// Merge changed domains only. A device's full stream override is atomic;
/// unrelated device edits and newer defaults remain owned by the service.
fn rebase_audio(
    original: &AudioSettings,
    edited: &AudioSettings,
    current: &AudioSettings,
) -> Result<AudioSettings, DraftFeedback> {
    let mut merged = current.clone();
    merged.backend = merge_value(
        original.backend,
        edited.backend,
        current.backend,
        Domain::Backend,
    )?;
    merged.processing = merge_value(
        original.processing,
        edited.processing,
        current.processing,
        Domain::Processing,
    )?;
    merged.input = merge_value(
        original.input,
        edited.input,
        current.input,
        Domain::InputDefaults,
    )?;
    merged.output = merge_value(
        original.output,
        edited.output,
        current.output,
        Domain::OutputDefaults,
    )?;
    for (original, edited, current, target, direction) in [
        (
            &original.input_overrides,
            &edited.input_overrides,
            &current.input_overrides,
            &mut merged.input_overrides,
            Direction::Input,
        ),
        (
            &original.output_overrides,
            &edited.output_overrides,
            &current.output_overrides,
            &mut merged.output_overrides,
            Direction::Output,
        ),
    ] {
        for id in original
            .keys()
            .chain(edited.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            let domain = match direction {
                Direction::Input => Domain::InputOverride(id.clone()),
                Direction::Output => Domain::OutputOverride(id.clone()),
            };
            let value = merge_value(original.get(id), edited.get(id), current.get(id), domain)?;
            if let Some(value) = value {
                target.insert(id.clone(), *value);
            } else {
                target.remove(id);
            }
        }
    }
    Ok(merged)
}

pub(crate) struct SettingsEditor {
    pub global: Draft,
    pub device: Draft,
    pub(crate) buffer_inputs: BufferInputs,
    pub(crate) buffer_probe: BufferProbe,
    pub focus: FocusHandle,
    pub previous_focus: Option<FocusHandle>,
    pub section: Section,
}

impl SettingsEditor {
    pub fn new(
        preferences: &crate::project::AppPreferences,
        window: &mut Window,
        cx: &mut Context<StudioShell>,
    ) -> Self {
        let draft = Draft::new(preferences.audio.clone(), preferences.latency_profile);
        Self {
            global: draft.clone(),
            device: draft,
            buffer_inputs: BufferInputs::new(window, cx),
            buffer_probe: BufferProbe::default(),
            focus: cx.focus_handle(),
            previous_focus: None,
            section: Section::Audio,
        }
    }

    pub fn draft(&self, editor: Editor) -> &Draft {
        match editor {
            Editor::Global => &self.global,
            Editor::Device => &self.device,
        }
    }

    pub fn draft_mut(&mut self, editor: Editor) -> &mut Draft {
        match editor {
            Editor::Global => &mut self.global,
            Editor::Device => &mut self.device,
        }
    }

    pub fn busy(&self) -> bool {
        self.global.pending.is_some() || self.device.pending.is_some()
    }
}

/// A device edit materializes the entire inherited stream once. Further edits
/// stay independent of subsequent defaults until the override is removed.
pub(crate) fn device_stream_mut<'a>(
    audio: &'a mut AudioSettings,
    direction: Direction,
    id: &str,
) -> &'a mut StreamSettings {
    match direction {
        Direction::Input => audio
            .input_overrides
            .entry(id.to_owned())
            .or_insert(audio.input),
        Direction::Output => audio
            .output_overrides
            .entry(id.to_owned())
            .or_insert(audio.output),
    }
}

impl StudioShell {
    /// Language applies immediately (not through the Save flow) because every
    /// rendered string reads the process-global locale; preferences persist in
    /// the background like density/profile writes.
    pub(crate) fn set_language(
        &mut self,
        language: crate::i18n::UiLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.values.language == language {
            return;
        }
        crate::i18n::apply(language);
        self.preferences.values.language = language;
        self.save_preferences(cx);
        // Strings stored in component state never re-read the locale on
        // re-render; the search placeholder must follow the switch like the
        // render-time t! calls do.
        self.graph_view.node_search.update(cx, |search, cx| {
            search.set_placeholder(t!("Search nodes"), window, cx);
        });
        for input in [&self.settings.plugins.search, &self.inspector.plugin_search] {
            input.update(cx, |search, cx| {
                search.set_placeholder(t!("Search plugins"), window, cx);
            });
        }
        self.settings.editor.buffer_inputs.relabel(window, cx);
        // The untitled name is presentational, so it follows the locale too;
        // a loaded document's name is user data and stays as authored.
        if self.project_io.path.is_none()
            && !self.project_io.busy
            && self.project_io.pending.is_none()
        {
            self.project_io.name = t!("Untitled session").into();
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.audio_draft_dirty(Editor::Global) && self.settings.editor.global.pending.is_none()
        {
            self.settings.editor.global = self.current_settings_draft(cx);
        }
        self.settings.editor.previous_focus = window.focused(cx);
        self.presentation.workspace = WorkspaceView::Settings {
            resume: self.presentation.workspace.page(),
        };
        self.chrome.project_menu = false;
        window.focus(&self.settings.editor.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.presentation.workspace = WorkspaceView::Page(self.presentation.workspace.page());
        self.settings.menu = None;
        if let Some(focus) = self.settings.editor.previous_focus.take() {
            window.focus(&focus, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    /// The gear's click: flips between the workspace page and the Settings
    /// page that replaces it.
    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.workspace.is_settings() {
            self.close_settings(window, cx);
        } else {
            self.open_settings(window, cx);
        }
    }

    pub(crate) fn keep_settings_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The modal is a sibling of the retained workspace. Moving focus also
        // removes graph Delete/Escape handlers from the keyboard dispatch path.
        if self.presentation.workspace.is_settings()
            && !self.settings.editor.focus.contains_focused(window, cx)
        {
            window.focus(&self.settings.editor.focus, cx);
        }
    }

    pub(crate) fn current_settings_draft(&self, cx: &App) -> Draft {
        let snapshot = &self.state.read(cx).snapshot;
        Draft::new(snapshot.audio_settings.clone(), snapshot.latency_profile)
    }

    pub(crate) fn inspect_device(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.settings.editor.device.dirty()
            && self.settings.editor.device.buffers.text.is_empty()
            && self.settings.editor.device.pending.is_none()
        {
            let mut fresh = self.current_settings_draft(cx);
            // A fresh draft restarts at revision 0; carrying the successor
            // keeps the replacement visible to the panel keys even when the
            // selection (and the captured values) compare equal — the draft
            // is a render input of the Devices and Inspector panels.
            fresh.revision = self.settings.editor.device.revision.wrapping_add(1);
            self.settings.editor.device = fresh;
        }
        self.devices.selected_device = Some(id);
        // Configure is an explicit request for the override editor.
        self.open_inspector();
        self.refresh_buffer_probe(cx);
        cx.notify();
    }

    /// Immediate preferences: apply to the live shell state and persist
    /// through the quiet write chain. The interface speaks for itself — a
    /// flipped control is already in effect, so there is nothing to save.
    pub(crate) fn set_density(&mut self, density: Density, cx: &mut Context<Self>) {
        if self.chrome.density == density {
            return;
        }
        self.chrome.density = density;
        self.preferences.values.density = if density == Density::Compact {
            crate::project::UiDensity::Compact
        } else {
            crate::project::UiDensity::Comfortable
        };
        self.save_preferences_quiet(cx);
        cx.notify();
    }

    pub(crate) fn set_meter_falloff(
        &mut self,
        falloff: crate::project::MeterFalloff,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.values.meters.falloff == falloff {
            return;
        }
        self.preferences.values.meters.falloff = falloff;
        self.save_preferences_quiet(cx);
        cx.notify();
    }

    pub(crate) fn set_peak_hold(
        &mut self,
        peak_hold: crate::project::PeakHold,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.values.meters.peak_hold == peak_hold {
            return;
        }
        self.preferences.values.meters.peak_hold = peak_hold;
        self.save_preferences_quiet(cx);
        cx.notify();
    }

    pub(crate) fn set_restore_last_project(&mut self, restore: bool, cx: &mut Context<Self>) {
        if self.preferences.values.restore_last_project == restore {
            return;
        }
        self.preferences.values.restore_last_project = restore;
        self.save_preferences_quiet(cx);
        cx.notify();
    }
}
