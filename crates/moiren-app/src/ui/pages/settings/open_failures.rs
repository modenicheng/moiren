use super::*;
use crate::service::{AppSnapshot, DeviceCatalog};
use moiren_engine::host::{BackendError, StreamOpenFailure};

pub(super) fn audio_apply_feedback(snapshot: &AppSnapshot) -> Option<AnyElement> {
    open_failure_panel(snapshot, None).or_else(|| {
        let cause = snapshot.error.as_deref()?;
        Some(
            NoticeBlock::danger()
                .body(t!(cause).into_owned())
                .into_any_element(),
        )
    })
}

pub(crate) fn open_failure_panel(
    snapshot: &AppSnapshot,
    device: Option<(&str, bool)>,
) -> Option<AnyElement> {
    let mut failures = snapshot
        .stream_open_failures
        .iter()
        .filter(|failure| {
            device.is_none_or(|(id, input)| failure.endpoint == id && failure.input == input)
        })
        .peekable();
    failures.peek()?;
    Some(
        div()
            .id("audio-open-failures")
            .gpui_test_observe()
            .child(
                NoticeBlock::danger()
                    .gap(px(theme::SPACE_2))
                    .p(px(theme::SPACE_3))
                    .border_1()
                    .border_color(theme::status::DANGER)
                    .title(t!("Device configuration failed"))
                    .body(t!("Audio continues without these streams."))
                    .children(failures.map(|failure| failure_row(&snapshot.catalog, failure)))
                    .child(label(t!(
                        "Edit the settings, save, then apply audio again."
                    ))),
            )
            .into_any_element(),
    )
}

fn failure_row(catalog: &DeviceCatalog, failure: &StreamOpenFailure) -> Div {
    let request = failure.requested;
    let rows = match (request.backend, failure.input) {
        (AudioBackend::Asio, _) => &catalog.asio_drivers,
        (AudioBackend::Wasapi, true) => &catalog.inputs,
        (AudioBackend::Wasapi, false) => &catalog.outputs,
    };
    let name = rows
        .iter()
        .find(|row| row.endpoint_id == failure.endpoint)
        .map(|row| row.name.as_str())
        .unwrap_or(&failure.endpoint);
    let stream = StreamSettings {
        sample_rate: request.hardware_sample_rate,
        mode: request.mode,
        format: request.sample_format,
        buffer_frames: request
            .period_frames
            .and_then(|frames| u32::try_from(frames).ok()),
    };
    div()
        .flex()
        .flex_col()
        .child(label(t!(
            "%{direction} · %{device}",
            direction = if failure.input {
                t!("Input")
            } else {
                t!("Output")
            },
            device = name
        )))
        .child(label(format!(
            "{} / {}",
            t!(request.backend.title()),
            stream_summary(request.backend, stream)
        )))
        .child(
            div()
                .text_color(theme::status::DANGER)
                .text_role(theme::TextRole::Label)
                .child(reason_text(&failure.reason)),
        )
}

fn reason_text(reason: &BackendError) -> String {
    match reason {
        BackendError::ExclusiveFormatUnsupported { sample_rate } => t!(
            "The device does not support the requested exclusive format at %{rate}. Try a different rate or format, or switch to Shared mode.",
            rate = rate_title(*sample_rate)
        ).into_owned(),
        BackendError::ExclusiveBufferBelowMinimum { requested_frames, minimum_frames, sample_rate, next_preset } => {
            let minimum = t!("%{requested} frames is below the device minimum of %{minimum} frames at %{rate}.",
                requested = requested_frames, minimum = minimum_frames, rate = rate_title(*sample_rate));
            let advice = match next_preset {
                Some(frames) => t!("Choose %{frames} frames or larger, or use Driver default.", frames = frames),
                None => t!("Use Driver default or choose another stream mode."),
            };
            format!("{minimum} {advice}")
        }
        error => t!("Device open failed: %{detail}", detail = error.to_string()).into_owned(),
    }
}
