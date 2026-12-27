use super::*;
use crate::service::{AppSnapshot, ExportIssue, ExportResourceState};
use crate::ui::{shell::controls::label, theme};
use moiren_core::graph::NodeId;

/// One whole percent: the resolution of the Windows session volume readout,
/// the inspector's absolute slider, and one wheel notch on an application
/// row's fader. Windows stores the scalar itself, so a fine-grained wheel
/// keeps its fractional share of this step.
pub(in crate::ui::pages::graph) const VOLUME_STEP: f32 = 0.01;

/// A known scalar Windows session volume as the whole percent the row and
/// the inspector both show. Unknown (`None`), muted and mixed rows are states
/// rather than one scalar and keep their own labels at the callers.
pub(in crate::ui::pages::graph) fn volume_text(gain: f32) -> String {
    format!("{:.0}%", gain * 100.)
}

/// The application row's readout: a muted or mixed row says so, an unknown
/// scalar stays `—`, and a known one uses the shared percent. The locale is
/// an argument so a caller can pin it: the row label is UI text, and parallel
/// tests (or a preferences switch) must not decide what this function says.
pub(in crate::ui::pages::graph) fn application_volume_text_in(
    session: &moiren_windows_sessions::session_mixer::ApplicationSession,
    locale: &str,
) -> std::borrow::Cow<'static, str> {
    if session.muted {
        t!("Muted", locale = locale)
    } else if session.mixed {
        t!("Mixed volumes", locale = locale)
    } else {
        session
            .volume
            .map_or_else(|| "—".into(), |gain| volume_text(gain).into())
    }
}

/// The row's readout in the process locale: the production entry point.
pub(in crate::ui::pages::graph) fn application_volume_text(
    session: &moiren_windows_sessions::session_mixer::ApplicationSession,
) -> std::borrow::Cow<'static, str> {
    application_volume_text_in(session, &rust_i18n::locale())
}

pub(in crate::ui) fn panel(
    node: NodeId,
    snapshot: &AppSnapshot,
    cx: &Context<StudioShell>,
) -> Option<Div> {
    Some(device_panel(
        snapshot.vad_session_device(node)?,
        snapshot,
        cx,
    ))
}

pub(in crate::ui::pages) fn device_panel(
    device: moiren_engine::node::VirtualEndpointId,
    snapshot: &AppSnapshot,
    cx: &Context<StudioShell>,
) -> Div {
    let status = snapshot
        .exports
        .iter()
        .find(|item| item.intent.endpoint_id == device);
    let panel = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("Application volumes")),
        );
    let readiness = match status.map(|status| status.resource) {
        Some(ExportResourceState::Unavailable) => status
            .and_then(|status| status.issue)
            .map(export_issue)
            .or_else(|| Some(t!("Virtual playback unavailable"))),
        Some(ExportResourceState::Present) => None,
        _ => Some(t!("Waiting for virtual playback device")),
    };
    if let Some(text) = readiness {
        return panel.child(label(text));
    }
    #[cfg(not(windows))]
    {
        let _ = cx;
        panel.child(label(t!("Windows audio sessions unavailable")))
    }
    #[cfg(windows)]
    {
        use crate::service::{VadApplicationValue, VadApplicationWrite};

        let status = status.expect("present status");
        let Some((native, endpoint)) = status.windows_name.as_ref().and_then(|name| {
            name.mmdevice_id
                .as_ref()
                .map(|endpoint| (name.native_identity, endpoint))
        }) else {
            return panel.child(label(t!("Waiting for Windows to discover the device")));
        };
        let Some(sessions) = &snapshot.vad_sessions else {
            return panel.child(label(t!("Windows audio sessions unavailable")));
        };
        let Some(sessions) = sessions
            .get(endpoint)
            .filter(|sessions| sessions.native_identity == native)
        else {
            return panel.child(label(t!("Reading application volumes")));
        };
        let panel = panel.when(sessions.error.is_some(), |panel| {
            panel.child(label(t!("Could not read all audio sessions")))
        });
        let panel = panel.when(sessions.write_error.is_some(), |panel| {
            panel.child(label(t!("Could not change all requested session volumes")))
        });
        if sessions.rows.is_empty() && sessions.error.is_none() {
            return panel.child(label(t!(
                "Choose this device in Windows Volume Mixer or the application's audio settings."
            )));
        }
        panel.children(sessions.rows.iter().map(|row| {
            let name = application_name(row).into_owned();
            let readout = if row.mixed {
                t!("Mixed volumes").into_owned()
            } else {
                row.volume.map_or_else(|| "—".into(), volume_text)
            };
            let generation = sessions.generation;
            let instances = row.instances.clone();
            let can_write = sessions.error.is_none() && (row.volume.is_some() || row.mixed);
            let endpoint = endpoint.clone();
            let state = cx.entity();
            let set = move |volume, cx: &mut App| {
                state.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::WriteVadApplication(VadApplicationWrite {
                            device,
                            endpoint: endpoint.clone(),
                            generation,
                            instances: instances.clone(),
                            value: VadApplicationValue::Volume(volume),
                        }));
                    });
                });
            };
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_0_5))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(theme::SPACE_1))
                        .child(div().min_w_0().truncate().child(name))
                        .child(label(if row.muted {
                            t!("Muted · %{volume}", volume = readout).into_owned()
                        } else {
                            readout
                        })),
                )
                .child(volume_slider(
                    format!("{device}-{}", row.key),
                    row.volume.filter(|_| !row.mixed),
                    can_write,
                    set,
                ))
        }))
    }
}

pub(in crate::ui::pages::graph) fn application_name(
    row: &moiren_windows_sessions::session_mixer::ApplicationSession,
) -> std::borrow::Cow<'_, str> {
    use moiren_windows_sessions::session_mixer::SessionRowKind;
    match row.kind {
        SessionRowKind::Application => row.name.as_deref().map_or_else(
            || t!("Unidentified audio session"),
            std::borrow::Cow::Borrowed,
        ),
        SessionRowKind::System => t!("System sounds"),
        SessionRowKind::Shared => t!("Shared audio session"),
        SessionRowKind::Unknown => t!("Unidentified audio session"),
    }
}

pub(in crate::ui) fn export_issue(issue: ExportIssue) -> std::borrow::Cow<'static, str> {
    match issue {
        ExportIssue::WindowsDisabled => {
            t!("This device is disabled in Windows. Enable it in Windows sound settings.")
        }
        ExportIssue::CheckingWindows => {
            t!("Windows has not confirmed that this device is available.")
        }
        ExportIssue::MissingUsbip => {
            t!("Install usbip-win2, then retry on the Devices page.")
        }
        ExportIssue::UsbipDeviceLost => {
            t!("This device disconnected. Retry on the Devices page.")
        }
        ExportIssue::UsbipAttachFailed => {
            t!("Could not add this device to Windows. Retry on the Devices page.")
        }
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct VolumeDrag(SharedString);

#[cfg(windows)]
impl Render for VolumeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[cfg(windows)]
fn volume_slider(
    key: String,
    value: Option<f32>,
    enabled: bool,
    set: impl Fn(f32, &mut App) + 'static,
) -> impl IntoElement {
    use std::cell::Cell;
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let key: SharedString = key.into();
    let set_at = Rc::new(move |x: Pixels, bounds: Bounds<Pixels>, cx: &mut App| {
        if bounds.size.width > px(0.) {
            let fraction = f32::from(x - bounds.left()) / f32::from(bounds.size.width);
            set((fraction * 100.).round().clamp(0., 100.) / 100., cx);
        }
    });
    div()
        .id(format!("vad-volume-{key}"))
        .relative()
        .h(px(theme::SPACE_4))
        .w_full()
        .flex()
        .items_center()
        .child(
            div()
                .h(px(theme::SPACE_1))
                .w_full()
                .overflow_hidden()
                .rounded_full()
                .bg(theme::border::STRONG)
                .when_some(value, |track, value| {
                    track.child(div().h_full().w(relative(value)).bg(theme::fg::SECONDARY))
                }),
        )
        .child(
            canvas(
                {
                    let bounds = bounds.clone();
                    move |rect, _, _| bounds.set(rect)
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .when(enabled, |slider| {
            slider
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(MouseButton::Left, {
                    let set_at = set_at.clone();
                    move |event, _, cx| {
                        set_at(event.position.x, bounds.get(), cx);
                        cx.stop_propagation();
                    }
                })
                .on_drag(VolumeDrag(key.clone()), |drag, _, _, cx| {
                    cx.new(|_| drag.clone())
                })
                .on_drag_move(move |event: &DragMoveEvent<VolumeDrag>, _, cx| {
                    if event.drag(cx).0 == key {
                        set_at(event.event.position.x, event.bounds, cx);
                        cx.stop_propagation();
                    }
                })
        })
}
