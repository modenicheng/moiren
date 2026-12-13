//! Raw device-buffer drafts and the inspector's control-side capability probe.

use std::collections::BTreeMap;
#[cfg(windows)]
use std::future::Future;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use moiren_engine::{
    audio_config::{AudioConfigError, validate_stream_buffer},
    boundary::ClockRole,
    node::DeviceOptions,
};
use moiren_i18n::t;

use super::*;
use crate::service::physical_device_backend;
use crate::ui::pages::devices::{DeviceTab, physical_device_row};

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct BufferEdits {
    pub(super) text: BTreeMap<StreamTarget, String>,
    errors: BTreeMap<StreamTarget, BufferError>,
}

impl BufferEdits {
    pub(super) fn clear(&mut self, targets: &[StreamTarget]) {
        for target in targets {
            self.text.remove(target);
            self.errors.remove(target);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufferError {
    NotInteger,
    Invalid(AudioConfigError),
    Waiting,
    #[cfg(windows)]
    Unsupported,
}

impl BufferError {
    fn text(self) -> String {
        match self {
            Self::NotInteger => {
                t!("Enter a whole number of frames, or clear the field for Auto.").into_owned()
            }
            Self::Invalid(error) => t!(error.to_string()).into_owned(),
            Self::Waiting => {
                t!("Wait for the device buffer check, then try again or use Auto.").into_owned()
            }
            #[cfg(windows)]
            Self::Unsupported => {
                t!("This buffer is not supported with the selected mode, format and sample rate.")
                    .into_owned()
            }
        }
    }
}

fn parse_buffer(text: &str) -> Result<Option<u32>, BufferError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BufferError::NotInteger);
    }
    // Any all-digit number that overflows u32 is outside the engine's range.
    let frames = text.parse().unwrap_or(u32::MAX);
    validate_stream_buffer(frames).map_err(BufferError::Invalid)?;
    Ok(Some(frames))
}

fn frames_text(frames: Option<u32>) -> String {
    frames.map_or_else(String::new, |frames| frames.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeKey {
    endpoint: String,
    direction: Direction,
    options: DeviceOptions,
    available: bool,
    // ASIO answers may come from the current native session; do not carry
    // those facts across a restart, or start a cold probe during an open.
    asio_session: Option<(crate::service::SessionGeneration, SessionPhase, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeStatus {
    Pending,
    Unknown,
    #[cfg(windows)]
    Known(moiren_windows_audio::buffer_support::BufferSupport),
}

impl ProbeStatus {
    fn check(self, frames: u32) -> Result<(), BufferError> {
        #[cfg(not(windows))]
        let _ = frames;
        match self {
            Self::Pending => Err(BufferError::Waiting),
            // Unknown is not a promise of support. Native open is still the
            // authority, and settings can be saved while a device is absent.
            Self::Unknown => Ok(()),
            #[cfg(windows)]
            Self::Known(support) => support
                .supports(frames)
                .then_some(())
                .ok_or(BufferError::Unsupported),
        }
    }

    fn note(self) -> String {
        match self {
            Self::Pending => t!("Checking device buffer support…").into_owned(),
            Self::Unknown => t!("Device buffer support is unknown. The device checks the request when audio opens.").into_owned(),
            #[cfg(windows)]
            Self::Known(support) => match support.max_frames() {
                Some(max) => t!("Device buffer bounds: %{min}–%{max} frames. Not every size in this range is supported.", min = support.min_frames(), max = max).into_owned(),
                None => t!("Device minimum: %{min} frames. The device checks the other limits when audio opens.", min = support.min_frames()).into_owned(),
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct BufferProbe {
    desired: Option<(u64, ProbeKey, ProbeStatus)>,
    running: Option<u64>,
    generation: u64,
    revision: u64,
}

impl BufferProbe {
    fn select(&mut self, key: Option<ProbeKey>) -> bool {
        if self.desired.as_ref().map(|(_, key, _)| key) == key.as_ref() {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.desired = key.map(|key| {
            let waiting = key.available && !key.asio_session.is_some_and(|(_, _, busy)| busy);
            (
                self.generation,
                key,
                if waiting {
                    ProbeStatus::Pending
                } else {
                    ProbeStatus::Unknown
                },
            )
        });
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    fn current_status(&self) -> ProbeStatus {
        self.desired
            .as_ref()
            .map_or(ProbeStatus::Unknown, |(_, _, status)| *status)
    }

    fn status(&self, key: &ProbeKey) -> ProbeStatus {
        match &self.desired {
            Some((_, current, status)) if current == key => *status,
            _ => ProbeStatus::Unknown,
        }
    }

    fn begin(&mut self) -> Option<(u64, ProbeKey)> {
        if self.running.is_some() {
            return None;
        }
        let (generation, key, ProbeStatus::Pending) = self.desired.as_ref()? else {
            return None;
        };
        self.running = Some(*generation);
        Some((*generation, key.clone()))
    }

    fn publish(&mut self, generation: u64, result: ProbeStatus) -> bool {
        if let Some((current, _, status)) = &mut self.desired
            && *current == generation
            && *status != result
        {
            *status = result;
            self.revision = self.revision.wrapping_add(1);
            return true;
        }
        false
    }

    fn expire(&mut self, generation: u64) -> bool {
        self.current_status() == ProbeStatus::Pending
            && self.publish(generation, ProbeStatus::Unknown)
    }

    fn finish(&mut self, generation: u64, result: ProbeStatus) -> bool {
        debug_assert_eq!(self.running, Some(generation));
        self.running = None;
        self.publish(generation, result)
    }
}

pub(crate) struct BufferInputs {
    global_input: Entity<InputState>,
    global_output: Entity<InputState>,
    device: Entity<InputState>,
    projected: [Option<(StreamTarget, String)>; 3],
}

impl BufferInputs {
    pub(super) fn new(window: &mut Window, cx: &mut Context<StudioShell>) -> Self {
        let input = |editor, direction, window: &mut Window, cx: &mut Context<StudioShell>| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Auto")));
            cx.subscribe(&input, move |shell, input, event: &InputEvent, cx| {
                let target = match editor {
                    Editor::Global => StreamTarget {
                        direction,
                        device: None,
                    },
                    Editor::Device => {
                        let Some(target) = shell.device_buffer_target() else {
                            return;
                        };
                        if !target.has_override(&shell.settings.editor.device.audio) {
                            return;
                        }
                        target
                    }
                };
                let draft = shell.settings.editor.draft_mut(editor);
                if draft.pending.is_some() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        // No validation or filtering while typing or pasting.
                        let value = input.read(cx).value();
                        if value.as_str() == frames_text(target.stream(&draft.audio).buffer_frames)
                        {
                            draft.buffers.text.remove(&target);
                        } else {
                            draft.buffers.text.insert(target.clone(), value.to_string());
                        }
                        draft.buffers.errors.remove(&target);
                        draft.changed();
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if shell.audio_draft_dirty(editor) => {
                        shell.save_audio_settings(editor, cx);
                    }
                    _ => {}
                }
            })
            .detach();
            input
        };
        Self {
            global_input: input(Editor::Global, Direction::Input, window, cx),
            global_output: input(Editor::Global, Direction::Output, window, cx),
            device: input(Editor::Device, Direction::Output, window, cx),
            projected: Default::default(),
        }
    }

    fn index(editor: Editor, direction: Direction) -> usize {
        match (editor, direction) {
            (Editor::Global, Direction::Input) => 0,
            (Editor::Global, Direction::Output) => 1,
            (Editor::Device, _) => 2,
        }
    }

    fn get(&self, editor: Editor, direction: Direction) -> &Entity<InputState> {
        match (editor, direction) {
            (Editor::Global, Direction::Input) => &self.global_input,
            (Editor::Global, Direction::Output) => &self.global_output,
            (Editor::Device, _) => &self.device,
        }
    }

    pub(crate) fn globals(&self) -> [Entity<InputState>; 2] {
        [self.global_input.clone(), self.global_output.clone()]
    }

    pub(crate) fn device(&self) -> &Entity<InputState> {
        &self.device
    }

    pub(super) fn relabel(&self, window: &mut Window, cx: &mut App) {
        for input in [&self.global_input, &self.global_output, &self.device] {
            input.update(cx, |input, cx| {
                input.set_placeholder(t!("Auto"), window, cx)
            });
        }
    }
}

pub(super) fn field(
    shell: &StudioShell,
    editor: Editor,
    target: &StreamTarget,
    prefix: &str,
) -> Div {
    let title = t!("Requested device buffer (frames)");
    let mut error = shell
        .settings
        .editor
        .draft(editor)
        .buffers
        .errors
        .get(target)
        .copied();
    let status =
        (editor == Editor::Device).then(|| shell.settings.editor.buffer_probe.current_status());
    if error == Some(BufferError::Waiting) && status != Some(ProbeStatus::Pending) {
        error = None;
    }
    fields::field(
        &title,
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .child(
                div()
                    .id(SharedString::from(format!("{prefix}-buffer")))
                    .child(
                        Input::new(
                            shell
                                .settings
                                .editor
                                .buffer_inputs
                                .get(editor, target.direction),
                        )
                        .aria_label(title.to_string())
                        .bg(theme::controls::RAISED)
                        .text_color(theme::TEXT)
                        .border_color(if error.is_some() {
                            theme::DANGER
                        } else {
                            theme::BORDER
                        })
                        .disabled(shell.settings.editor.busy()),
                    )
                    .gpui_test_observe(),
            )
            .children(
                match error {
                    Some(error) => Some((error.text(), theme::DANGER)),
                    None => status.map(|status| {
                        (
                            status.note(),
                            if status == ProbeStatus::Pending {
                                theme::WARNING
                            } else {
                                theme::TEXT_MUTED
                            },
                        )
                    }),
                }
                .map(|(text, color)| {
                    div()
                        .id(SharedString::from(format!("{prefix}-buffer-feedback")))
                        .aria_label(text.clone())
                        .text_size(px(theme::TEXT_SM))
                        .text_color(color)
                        .child(text)
                        .gpui_test_observe()
                }),
            ),
    )
}

impl StreamTarget {
    fn has_override(&self, audio: &AudioSettings) -> bool {
        self.device.as_ref().is_some_and(|id| match self.direction {
            Direction::Input => audio.input_overrides.contains_key(id),
            Direction::Output => audio.output_overrides.contains_key(id),
        })
    }
}

impl StudioShell {
    fn device_buffer_target(&self) -> Option<StreamTarget> {
        let direction = match self.devices.device_tab {
            DeviceTab::Inputs => Direction::Input,
            DeviceTab::Outputs => Direction::Output,
            _ => return None,
        };
        self.devices
            .selected_device
            .as_ref()
            .map(|id| StreamTarget {
                direction,
                device: Some(id.clone()),
            })
    }

    fn buffer_probe_key(
        &self,
        target: &StreamTarget,
        audio: &AudioSettings,
        cx: &App,
    ) -> Option<ProbeKey> {
        let state = self.state.read(cx);
        let snapshot = &state.snapshot;
        let endpoint = target.device.as_ref()?;
        let backend = physical_device_backend(endpoint);
        let mut options = target.stream(audio).device_options(
            backend,
            audio.processing.sample_rate,
            ClockRole::Follower,
        );
        // Requested frames do not affect which frames the device supports.
        options.period_frames = None;
        let busy = state.pending_request
            || snapshot.graph.pending_revision.is_some()
            || matches!(
                snapshot.phase,
                SessionPhase::Starting
                    | SessionPhase::Stopping
                    | SessionPhase::Exiting
                    | SessionPhase::Exited
            );
        Some(ProbeKey {
            endpoint: endpoint.clone(),
            direction: target.direction,
            options,
            available: physical_device_row(
                &snapshot.catalog,
                endpoint,
                target.direction == Direction::Input,
            )
            .is_some(),
            asio_session: (backend == AudioBackend::Asio).then_some((
                snapshot.generation,
                snapshot.phase,
                busy,
            )),
        })
    }

    pub(crate) fn sync_buffer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.workspace.is_settings() {
            for direction in [Direction::Input, Direction::Output] {
                self.sync_buffer_input(
                    Editor::Global,
                    StreamTarget {
                        direction,
                        device: None,
                    },
                    window,
                    cx,
                );
            }
        } else if self.presentation.page() == Page::Devices
            && let Some(target) = self.device_buffer_target()
        {
            self.sync_buffer_input(Editor::Device, target, window, cx);
        }
        self.refresh_buffer_probe(cx);
    }

    fn sync_buffer_input(
        &mut self,
        editor: Editor,
        target: StreamTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.settings.editor.draft(editor);
        let value = draft
            .buffers
            .text
            .get(&target)
            .cloned()
            .unwrap_or_else(|| frames_text(target.stream(&draft.audio).buffer_frames));
        let inputs = &mut self.settings.editor.buffer_inputs;
        let direction = target.direction;
        let projected = &mut inputs.projected[BufferInputs::index(editor, direction)];
        if projected
            .as_ref()
            .is_some_and(|(old_target, old_value)| *old_target == target && *old_value == value)
        {
            return;
        }
        // A native keystroke may repaint before its Change event reaches the
        // shell. Only project a change from the draft, not every repaint.
        *projected = Some((target, value.clone()));
        let input = inputs.get(editor, direction);
        if input.read(cx).value().as_str() != value {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    pub(super) fn refresh_buffer_probe(&mut self, cx: &mut Context<Self>) {
        let key = if !self.presentation.workspace.is_settings()
            && self.presentation.page() == Page::Devices
            && self.chrome.inspector_open
        {
            self.device_buffer_target()
                .and_then(|target| self.device_probe_key(&target, cx))
        } else {
            None
        };
        let probe = &mut self.settings.editor.buffer_probe;
        if probe.select(key) {
            if probe.current_status() == ProbeStatus::Pending {
                Self::expire_buffer_probe(probe.generation, cx);
            }
            cx.notify();
        }
        self.start_buffer_probe(cx);
    }

    fn device_probe_key(&self, target: &StreamTarget, cx: &App) -> Option<ProbeKey> {
        // Device overrides are rebased against the latest global settings;
        // the inherited processing rate comes from there, not the old draft.
        let snapshot = &self.state.read(cx).snapshot;
        let draft = &self.settings.editor.device;
        let mut key = self.buffer_probe_key(target, &snapshot.audio_settings, cx)?;
        if target.has_override(&draft.audio) {
            key.options = target.stream(&draft.audio).device_options(
                key.options.backend,
                snapshot.audio_settings.processing.sample_rate,
                ClockRole::Follower,
            );
            key.options.period_frames = None;
        } else {
            key.options = (StreamTarget {
                direction: target.direction,
                device: None,
            })
            .stream(&snapshot.audio_settings)
            .device_options(
                key.options.backend,
                snapshot.audio_settings.processing.sample_rate,
                ClockRole::Follower,
            );
            key.options.period_frames = None;
        }
        Some(key)
    }

    fn start_buffer_probe(&mut self, cx: &mut Context<Self>) {
        let Some((generation, key)) = self.settings.editor.buffer_probe.begin() else {
            return;
        };
        let query = query_on_worker(key);
        cx.spawn(async move |this, cx| {
            let status = query.await;
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .settings
                    .editor
                    .buffer_probe
                    .finish(generation, status)
                {
                    cx.notify();
                }
                shell.refresh_buffer_probe(cx);
            });
        })
        .detach();
    }

    fn expire_buffer_probe(generation: u64, cx: &mut Context<Self>) {
        // A slow native driver must not block explicit input indefinitely. Still
        // keep the native job single-flight until it really returns.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.settings.editor.buffer_probe.expire(generation) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn buffer_targets(&self, editor: Editor) -> Vec<StreamTarget> {
        match editor {
            Editor::Global => [Direction::Input, Direction::Output]
                .map(|direction| StreamTarget {
                    direction,
                    device: None,
                })
                .into(),
            Editor::Device => self.device_buffer_target().into_iter().collect(),
        }
    }

    pub(super) fn audio_draft_dirty(&self, editor: Editor) -> bool {
        let draft = self.settings.editor.draft(editor);
        draft.dirty()
            || self
                .buffer_targets(editor)
                .iter()
                .any(|target| draft.buffers.text.contains_key(target))
    }

    pub(crate) fn reset_device_buffer_text(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.device_buffer_target() {
            let buffers = &mut self.settings.editor.device.buffers;
            buffers.text.remove(&target);
            buffers.errors.remove(&target);
        }
        self.refresh_buffer_probe(cx);
    }

    /// Parse first; never create a typed audio draft from a rejected field. The
    /// returned draft is local to this submission until a request is accepted.
    pub(super) fn buffer_submission(
        &mut self,
        editor: Editor,
        cx: &mut Context<Self>,
    ) -> Option<Draft> {
        self.refresh_buffer_probe(cx);
        let mut parsed = self.settings.editor.draft(editor).clone();
        let mut errors = Vec::new();
        for target in self.buffer_targets(editor) {
            if editor == Editor::Device && !target.has_override(&parsed.audio) {
                continue;
            }
            let result = parsed
                .buffers
                .text
                .get(&target)
                .map_or_else(
                    || Ok(target.stream(&parsed.audio).buffer_frames),
                    |text| parse_buffer(text),
                )
                .and_then(|frames| {
                    if let Some(frames) = frames {
                        validate_stream_buffer(frames).map_err(BufferError::Invalid)?;
                        if let Some(key) = self.device_probe_key(&target, cx) {
                            self.settings
                                .editor
                                .buffer_probe
                                .status(&key)
                                .check(frames)?;
                        }
                    }
                    Ok(frames)
                });
            match result {
                Ok(frames) => target.stream_mut(&mut parsed).buffer_frames = frames,
                Err(error) => errors.push((target, error)),
            }
        }
        let targets = self.buffer_targets(editor);
        let draft = self.settings.editor.draft_mut(editor);
        for target in targets {
            draft.buffers.errors.remove(&target);
        }
        if errors.is_empty() {
            Some(parsed)
        } else {
            draft.changed();
            draft.buffers.errors.extend(errors);
            cx.notify();
            None
        }
    }
}

#[cfg(windows)]
fn query_on_worker(key: ProbeKey) -> impl Future<Output = ProbeStatus> {
    use std::sync::{Arc, Mutex};
    use std::task::{Poll, Waker};

    // Native COM/driver code can block indefinitely; do not give it a GPUI
    // worker. The owner queues at most one probe until this thread returns.
    let completion = Arc::new(Mutex::new((None, None::<Waker>)));
    if cfg!(test) {
        // Headless tests must never activate audio drivers.
        completion.lock().unwrap().0 = Some(ProbeStatus::Unknown);
    } else {
        let publish = completion.clone();
        const THREAD_NAME: &str = "moiren-buffer-probe";
        let spawn = std::thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                let worker = moiren_engine::threads::register_thread(
                    THREAD_NAME,
                    moiren_engine::threads::ThreadClass::Control,
                );
                worker.enter();
                let status =
                    std::panic::catch_unwind(|| query_support(key)).unwrap_or(ProbeStatus::Unknown);
                let waker = {
                    let mut completion = publish.lock().unwrap();
                    completion.0 = Some(status);
                    completion.1.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        if let Err(error) = spawn {
            log::warn!(target: "moiren::app", "Could not start the buffer probe: {error}");
            completion.lock().unwrap().0 = Some(ProbeStatus::Unknown);
        }
    }
    std::future::poll_fn(move |cx| {
        let mut completion = completion.lock().unwrap();
        if let Some(status) = completion.0.take() {
            Poll::Ready(status)
        } else {
            completion.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    })
}

#[cfg(windows)]
fn query_support(key: ProbeKey) -> ProbeStatus {
    match moiren_windows_audio::buffer_support::query_buffer_support(
        &key.endpoint,
        key.direction == Direction::Input,
        key.options,
    ) {
        Ok(support) => ProbeStatus::Known(support),
        Err(error) => {
            log::debug!(target: "moiren::app", "Device buffer capability is unknown: {error}");
            ProbeStatus::Unknown
        }
    }
}

#[cfg(not(windows))]
async fn query_on_worker(_: ProbeKey) -> ProbeStatus {
    ProbeStatus::Unknown
}

#[cfg(test)]
mod tests {
    use super::{BufferError, BufferProbe, Direction, ProbeKey, ProbeStatus, parse_buffer};
    use moiren_engine::audio_config::AudioConfigError;

    #[test]
    fn stream_buffer_parses_only_auto_or_supported_host_frame_counts() {
        assert_eq!(parse_buffer(""), Ok(None));
        assert_eq!(parse_buffer(" \t"), Ok(None));
        for (text, frames) in [("4", 4), (" 00192 ", 192), ("4096", 4096)] {
            assert_eq!(parse_buffer(text), Ok(Some(frames)), "{text}");
        }
        for text in ["0", "3", "63", "4097", "99999999999999999999"] {
            assert_eq!(
                parse_buffer(text),
                Err(BufferError::Invalid(
                    AudioConfigError::InvalidStreamBufferSize
                )),
                "{text}"
            );
        }
        for text in ["-4", "+4", "128.0", "128 frames", "12 8"] {
            assert_eq!(parse_buffer(text), Err(BufferError::NotInteger), "{text}");
        }
    }

    fn key(endpoint: &str) -> ProbeKey {
        ProbeKey {
            endpoint: endpoint.into(),
            direction: Direction::Output,
            options: Default::default(),
            available: true,
            asio_session: None,
        }
    }

    #[test]
    fn stale_completion_cannot_publish_even_after_returning_to_the_same_device() {
        let mut probe = BufferProbe::default();
        let original = key("a");
        assert!(probe.select(Some(original.clone())));
        let (first, _) = probe.begin().unwrap();
        assert!(probe.select(Some(key("b"))));
        assert!(probe.begin().is_none());
        assert!(probe.select(Some(original.clone())));
        assert!(!probe.finish(first, ProbeStatus::Unknown));
        assert!(!probe.expire(first));
        assert_eq!(probe.status(&original), ProbeStatus::Pending);
        let (latest, target) = probe.begin().unwrap();
        assert_eq!(target, original);
        assert_ne!(latest, first);
        assert!(probe.finish(latest, ProbeStatus::Unknown));
        assert_eq!(probe.status(&original).check(192), Ok(()));
    }
}
