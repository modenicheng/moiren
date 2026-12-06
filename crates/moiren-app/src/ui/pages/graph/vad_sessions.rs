use super::*;
use crate::service::{AppSnapshot, ExportIssue, ExportResourceState};
use crate::ui::{shell::controls::label, theme};
use moiren_core::graph::NodeId;

pub(super) fn panel(
    node: NodeId,
    snapshot: &AppSnapshot,
    cx: &Context<StudioShell>,
) -> Option<Div> {
    let device = snapshot.vad_session_device(node)?;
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
        return Some(panel.child(label(text)));
    }
    #[cfg(not(windows))]
    {
        let _ = cx;
        Some(panel.child(label(t!("Windows audio sessions unavailable"))))
    }
    #[cfg(windows)]
    {
        use crate::service::VadApplicationVolume;
        use moiren_windows_audio::session_mixer::SessionRowKind;

        let status = status.expect("present status");
        let Some((native, endpoint)) = status.windows_name.as_ref().and_then(|name| {
            name.mmdevice_id
                .as_ref()
                .map(|endpoint| (name.native_identity, endpoint))
        }) else {
            return Some(panel.child(label(t!("Waiting for Windows to discover the device"))));
        };
        let Some(sessions) = &snapshot.vad_sessions else {
            return Some(panel.child(label(t!("Windows audio sessions unavailable"))));
        };
        let Some(sessions) = sessions
            .get(endpoint)
            .filter(|sessions| sessions.native_identity == native)
        else {
            return Some(panel.child(label(t!("Reading application volumes"))));
        };
        let enabled = status.active_revision.is_some() && status.gate_open;
        let panel = panel.when(!enabled, |panel| {
            panel.child(label(t!("Virtual playback is not active in the graph")))
        });
        let panel = panel.when(sessions.error.is_some(), |panel| {
            panel.child(label(t!("Could not read all audio sessions")))
        });
        let panel = panel.when(sessions.write_error.is_some(), |panel| {
            panel.child(label(t!("Could not change all requested session volumes")))
        });
        if sessions.rows.is_empty() && sessions.error.is_none() {
            return Some(panel.child(label(t!(
                "Choose this device in Windows Volume Mixer or the application's audio settings."
            ))));
        }
        Some(panel.children(sessions.rows.iter().map(|row| {
            let name = match row.kind {
                SessionRowKind::Application => row
                    .name
                    .clone()
                    .unwrap_or_else(|| t!("Unidentified audio session").into_owned()),
                SessionRowKind::System => t!("System sounds").into_owned(),
                SessionRowKind::Shared => t!("Shared audio session").into_owned(),
                SessionRowKind::Unknown => t!("Unidentified audio session").into_owned(),
            };
            let readout = if row.mixed {
                t!("Mixed volumes").into_owned()
            } else {
                row.volume
                    .map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.))
            };
            let generation = sessions.generation;
            let instances = row.instances.clone();
            let can_write =
                enabled && sessions.error.is_none() && (row.volume.is_some() || row.mixed);
            let endpoint = endpoint.clone();
            let state = cx.entity();
            let set = move |volume, cx: &mut App| {
                state.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::SetVadApplicationVolume(VadApplicationVolume {
                            node,
                            device,
                            endpoint: endpoint.clone(),
                            generation,
                            instances: instances.clone(),
                            volume,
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
                        .child(label(if row.active {
                            t!("Session active")
                        } else {
                            t!("Session idle")
                        }))
                        .child(label(if row.muted {
                            t!("Muted · %{volume}", volume = readout).into_owned()
                        } else {
                            readout
                        })),
                )
                .child(volume_slider(
                    row.key.clone(),
                    row.volume.filter(|_| !row.mixed),
                    can_write,
                    set,
                ))
        })))
    }
}

pub(in crate::ui) fn export_issue(issue: ExportIssue) -> std::borrow::Cow<'static, str> {
    match issue {
        ExportIssue::MissingUsbip => {
            t!("usbip-win2 was not found. Install it, then disable and enable this device.")
        }
        ExportIssue::WindowsDefault => t!(
            "Windows chose this device as a default output. Select another default output, then disable and enable this device."
        ),
        ExportIssue::UsbipDeviceLost => {
            t!("The USB/IP playback device disconnected. Disable and enable it to reconnect.")
        }
        ExportIssue::UsbipAttachFailed => t!(
            "Could not create the USB/IP playback device. Check the log, then disable and enable it to retry."
        ),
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
                .bg(theme::BORDER_STRONG)
                .when_some(value, |track, value| {
                    track.child(div().h_full().w(relative(value)).bg(theme::TEXT_MUTED))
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
