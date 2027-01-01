use moiren_i18n::t;

use super::menu::ValueField;
use super::*;
use crate::ui::widgets::segmented::SegmentedControl;

/// Draft-backed segmented group for the audio transaction: clicks land in the
/// draft and stay there until Save.
pub(crate) fn choices<T: Copy + PartialEq + 'static>(
    shell: &StudioShell,
    editor: Editor,
    id: &str,
    selected: T,
    options: impl IntoIterator<Item = (T, String)>,
    set: impl Fn(&mut Draft, T) + 'static,
    cx: &Context<StudioShell>,
) -> SegmentedControl {
    segmented(
        shell,
        id,
        selected,
        options,
        move |shell, value, _, cx| {
            if value == selected {
                return;
            }
            let draft = shell.settings.editor.draft_mut(editor);
            if draft.pending.is_none() {
                set(draft, value);
                draft.changed();
            }
            cx.notify();
        },
        cx,
    )
}

/// Both draft and immediate choices share selection and busy state.
pub(crate) fn segmented<T: Copy + PartialEq + 'static>(
    shell: &StudioShell,
    id: &str,
    selected: T,
    options: impl IntoIterator<Item = (T, String)>,
    set: impl Fn(&mut StudioShell, T, &mut Window, &mut Context<StudioShell>) + 'static,
    cx: &Context<StudioShell>,
) -> SegmentedControl {
    let set = std::rc::Rc::new(set);
    let mut group = SegmentedControl::new(id.to_owned()).disabled(shell.settings.editor.busy());
    for (value, title) in options {
        let this = cx.entity();
        let set = set.clone();
        group = group.segment(title, value == selected, move |_, window, cx| {
            this.update(cx, |shell, cx| set(shell, value, window, cx));
        });
    }
    group
}

/// A [`field`]'s or [`row`]'s name. The note, when there is one, is a
/// tooltip: it answers a question the user asks by hovering, instead of a
/// paragraph they must read past. Bare names stay bare labels, so their hit
/// area does not change.
fn title_label(title: &str, note: Option<SharedString>) -> AnyElement {
    let Some(note) = note else {
        return label(title.to_owned()).into_any_element();
    };
    div()
        .id(SharedString::from(format!("field-note-{title}")))
        .self_start()
        .tooltip(move |window, cx| component::tooltip::Tooltip::new(note.clone()).build(window, cx))
        .child(label(title.to_owned()))
        .into_any_element()
}

pub(crate) fn field(title: &str, value: impl IntoElement) -> Div {
    field_layout(title, None, value)
}

/// A [`field`] whose label carries the one note a value can't say for
/// itself (see [`title_label`]).
fn field_with_note(title: &str, note: impl Into<SharedString>, value: impl IntoElement) -> Div {
    field_layout(title, Some(note.into()), value)
}

fn field_layout(title: &str, note: Option<SharedString>, value: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5))
        .child(title_label(title, note))
        .child(value)
}

/// The settings form row's vertical inset, deliberately off the spacing
/// grid: measured against the 1 px hairline dividers between rows
/// ([`rows`]) so the row's label and control sit at the page's reading
/// rhythm. Its own small token on purpose — the interactive form row (a
/// 28 px control plus this inset on each side, wrapping) is not the
/// read-only `PropertyRow`, whose 28 px minimum the inspector's detail rows
/// share; the two are not merged.
const FIELD_ROW_PAD_Y: f32 = 7.;

/// A settings row: name on the left, the control that changes it on the
/// right. Dividers between rows come from [`rows`].
pub(crate) fn row(title: &str, control: impl IntoElement) -> Div {
    row_layout(title, None, control)
}

/// A [`row`] whose name carries a hover note (see [`field_with_note`]).
pub(crate) fn row_with_note(
    title: &str,
    note: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    row_layout(title, Some(note.into()), control)
}

fn row_layout(title: &str, note: Option<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_3))
        .py(px(FIELD_ROW_PAD_Y))
        .child(title_label(title, note))
        .child(control)
}

/// Lays out [`row`]s with hairline dividers between them (never on the
/// group's outer edges).
pub(crate) fn rows(items: impl IntoIterator<Item = Div>) -> Div {
    let mut group = div().flex().flex_col();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            group = group.child(div().h(px(theme::HAIRLINE_W)).bg(theme::border::HAIRLINE));
        }
        group = group.child(item);
    }
    group
}

pub(crate) fn rate_title(rate: u32) -> String {
    format!("{} kHz", rate as f32 / 1000.)
}

pub(crate) fn buffer_title(frames: u32, rate: u32) -> String {
    format!("{frames} / {:.2} ms", frames as f64 * 1000. / rate as f64)
}

/// The dropdown affordance: a control-styled trigger showing the current
/// value; clicking opens the value menu at the click position (see
/// [`ValueMenu`]). The trigger itself shows no open state — the menu
/// covering the page is the open state.
pub(crate) fn select_trigger(
    shell: &StudioShell,
    editor: Editor,
    id: &str,
    target: StreamTarget,
    field: ValueField,
    title: String,
    cx: &Context<StudioShell>,
) -> ActionButton {
    let this = cx.entity();
    button(SharedString::from(format!("{id}-trigger")), title)
        .variant(ButtonVariant::Secondary)
        .trailing_icon(ActionIcon::ChevronDown)
        .disabled(shell.settings.editor.busy())
        .on_click(move |event, _, cx| {
            this.update(cx, |shell, cx| {
                shell.settings.menu = Some(ValueMenu {
                    editor,
                    target: target.clone(),
                    field,
                    at: event.position(),
                });
                cx.notify();
            });
        })
}

fn rate_value(rate: Option<u32>) -> String {
    rate.map(rate_title)
        .unwrap_or_else(|| t!("Follow processing").into_owned())
}

pub(crate) fn stream_editor(
    shell: &StudioShell,
    editor: Editor,
    direction: Direction,
    device: Option<&str>,
    cx: &Context<StudioShell>,
) -> Div {
    let draft = shell.settings.editor.draft(editor);
    let audio = &draft.audio;
    let stream = match (direction, device) {
        (Direction::Input, Some(id)) => audio.effective_input(id),
        (Direction::Output, Some(id)) => audio.effective_output(id),
        (Direction::Input, None) => audio.input,
        (Direction::Output, None) => audio.output,
    };
    let prefix = match (direction, device) {
        (Direction::Input, None) => "default-input",
        (Direction::Output, None) => "default-output",
        (Direction::Input, Some(_)) => "device-input",
        (Direction::Output, Some(_)) => "device-output",
    };
    let target = StreamTarget {
        direction,
        device: device.map(str::to_owned),
    };
    // Global defaults also cover WASAPI streams, regardless of startup policy.
    let wasapi_fields =
        device.is_none_or(|id| crate::service::physical_device_backend(id) == AudioBackend::Wasapi);
    let mut view = div().flex().flex_col().gap(px(14.));
    if wasapi_fields {
        view = view.child(field_with_note(
            &t!("WASAPI mode"),
            t!("Exclusive requests sole access to the device and needs its support.").into_owned(),
            choices(
                shell,
                editor,
                &format!("{prefix}-mode"),
                stream.mode,
                [
                    (DeviceMode::Shared, t!("Shared").into()),
                    (DeviceMode::Exclusive, t!("Exclusive").into()),
                ],
                {
                    let target = target.clone();
                    move |draft, value| target.stream_mut(draft).mode = value
                },
                cx,
            ),
        ));
    }
    let rate_target = target.clone();
    view = view.child(field(
        &t!("Requested sample rate"),
        select_trigger(
            shell,
            editor,
            &format!("{prefix}-rate"),
            rate_target,
            ValueField::StreamRate,
            rate_value(stream.sample_rate),
            cx,
        ),
    ));
    if wasapi_fields {
        let format_target = target.clone();
        view = view.child(field(
            &if device.is_none() {
                t!("WASAPI client sample format")
            } else {
                t!("Client sample format")
            },
            select_trigger(
                shell,
                editor,
                &format!("{prefix}-format"),
                format_target,
                ValueField::StreamFormat,
                t!(stream.format.title()).into_owned(),
                cx,
            ),
        ));
    } else {
        view = view.child(detail(
            &t!("Sample encoding"),
            t!("Determined by ASIO driver"),
        ));
    }
    view.child(super::buffer::field(shell, editor, &target, prefix))
}

/// The action bar pinned under the device override inspector's scroll area.
pub(crate) fn footer(shell: &StudioShell, editor: Editor, cx: &Context<StudioShell>) -> Div {
    div()
        .flex_none()
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .border_t_1()
        .border_color(theme::border::DEFAULT)
        // No fill of its own: the bar sits on the inspector panel that
        // carries it instead of drawing a second band across the bottom.
        .child(actions(shell, editor, cx))
}

/// The draft status line over the discard/save/restart buttons. It has no
/// chrome of its own, so it lays out wherever the caller puts it: the last
/// block of the settings page's scrolled column, or inside [`footer`].
pub(crate) fn actions(shell: &StudioShell, editor: Editor, cx: &Context<StudioShell>) -> Div {
    let draft = shell.settings.editor.draft(editor);
    let state = shell.state.read(cx);
    let running = state.snapshot.phase == SessionPhase::Running;
    let saving = shell.settings.editor.busy();
    let dirty = shell.audio_draft_dirty(editor);
    let exiting = matches!(
        state.snapshot.phase,
        SessionPhase::Exiting | SessionPhase::Exited
    );
    let applying = state.pending_request
        || state.snapshot.graph.pending_revision.is_some()
        || matches!(
            state.snapshot.phase,
            SessionPhase::Starting | SessionPhase::Stopping
        );
    let prefix = if editor == Editor::Global {
        "settings"
    } else {
        "device-settings"
    };
    let this = cx.entity();
    let apply_this = this.clone();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .id(SharedString::from(format!("{prefix}-feedback")))
                .text_role(theme::TextRole::Label)
                .text_color(match draft.feedback.as_ref() {
                    Some(feedback) if feedback.is_error() => theme::status::DANGER,
                    _ => theme::fg::SECONDARY,
                })
                // The stored status translates here with the current
                // locale (design 21 §4); the fallbacks are paint-time
                // t! calls like every other rendered string.
                .child(match draft.feedback.as_ref() {
                    Some(feedback) => super::model::feedback_text(feedback),
                    None => {
                        if dirty {
                            t!("Unsaved changes").into_owned()
                        } else if running {
                            t!(
                                "Requested settings and active audio are shown separately in Diagnostics."
                            )
                            .into_owned()
                        } else {
                            t!("Save stores your settings. Apply Audio tries them on the current graph.").into_owned()
                        }
                    }
                })
                .gpui_test_observe(),
        )
        // Saving audio writes the preferences file, so the preference write's
        // own outcome belongs beside the buttons that caused it — never on
        // the project status channel (D10). The device editor's footer keeps
        // to its draft: only a global save reports a preference write here.
        .when(editor == Editor::Global, |view| {
            view.when_some(shell.preferences.message.clone(), |view, message| {
                let text = message.text();
                view.child(
                    div()
                        .id("settings-preferences-message")
                        .aria_label(text.clone())
                        .text_role(theme::TextRole::Label)
                        .text_color(theme::fg::SECONDARY)
                        .child(label(text))
                        .gpui_test_observe(),
                )
            })
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::SPACE_2))
                .justify_end()
                .child(
                    button(
                        SharedString::from(format!("{prefix}-discard")),
                        t!("Discard changes"),
                    )
                    .disabled(saving || exiting || !dirty)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.discard_audio_settings(editor, cx);
                        })
                    }),
                )
                .child(
                    button(SharedString::from(format!("{prefix}-save")), t!("Save"))
                        .variant(if dirty {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .disabled(saving || exiting || !dirty)
                        .on_click({
                            let this = cx.entity();
                            move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    shell.save_audio_settings(editor, cx)
                                })
                            }
                        }),
                )
                .child(
                    button(
                        SharedString::from(format!("{prefix}-apply")),
                        t!("Apply Audio"),
                    )
                    .variant(if dirty {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Primary
                    })
                    .disabled(saving || exiting || applying || dirty)
                    .on_click(move |_, _, cx| {
                        apply_this.update(cx, |shell, cx| {
                            shell.apply_audio_settings(editor, cx);
                        })
                    }),
                ),
        )
}
