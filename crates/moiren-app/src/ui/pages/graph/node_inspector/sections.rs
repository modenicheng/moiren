//! The inspector's per-`NodeKind` sections: the source/sink binding pickers
//! over the shared [`binding_choices`] list (issue #119) and the
//! gain/pan/compressor parameter sections. Each function appends its section
//! to the inspector column and hands it back, so [`super::inspector`] stays
//! a linear assembly dispatching by kind.

use rust_i18n::t;

use super::*;
use crate::service::{GraphEdit, InputSelection};
use crate::ui::pages::graph::{binding_choices, binding_menu};
use crate::ui::pages::inspector_dials::{Dial, dial_bank, dial_control};

pub(super) fn source_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    stored: Option<super::node_catalog::SourceClass>,
    id: moiren_core::graph::NodeId,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let bound_export = snapshot
        .graph
        .exports
        .iter()
        .find(|export| export.enabled && export.binding == Some(id));
    view = view.child(inspector_caption(t!("Source"))).child(label(
        bound_export
            .map(|export| export.name.clone())
            .or_else(|| {
                entry
                    .source
                    .as_ref()
                    .map(|source| crate::ui::presentation::source_name(snapshot, source))
            })
            .unwrap_or_else(|| t!("Not bound · choose a resource").into()),
    ));
    // The one shared choice list (issue #119): the same ordered entries
    // the chip menu offers, rendered as this panel's pick buttons. The
    // class filter (2026-11-13 split) narrows it to this node's class.
    let class = binding_choices::effective_source_class(snapshot, entry, stored);
    let choices = binding_choices::source_choices(snapshot, entry, class);
    let has_resources = choices.iter().any(|choice| {
        matches!(
            choice.target,
            binding_choices::BindingTarget::Input { .. }
                | binding_choices::BindingTarget::PlaybackExport { .. }
                | binding_choices::BindingTarget::Process { .. }
                | binding_choices::BindingTarget::Tone { .. }
        )
    });
    if !has_resources {
        // Literal `t!` keys per class keep the i18n ledger's two-way check
        // working (a runtime-key lookup would need a dynamic exception).
        let empty_copy = match class {
            super::node_catalog::SourceClass::Physical => {
                t!("No physical input is available. Connect or enable a device.").to_string()
            }
            super::node_catalog::SourceClass::Virtual => {
                t!("No virtual device exists yet. Create one on the Devices page.").to_string()
            }
            super::node_catalog::SourceClass::Application => {
                t!("No application is producing audio right now.").to_string()
            }
            // The tone generator is itself the class's resource, so this
            // arm is unreachable; it exists to keep the match exhaustive.
            super::node_catalog::SourceClass::Tone => String::new(),
        };
        if !empty_copy.is_empty() {
            view = view.child(label(empty_copy));
        }
    }
    for choice in choices {
        let is_tone = matches!(choice.target, binding_choices::BindingTarget::Tone { .. });
        view = view.child(binding_choice_button(cx.entity(), choice));
        // The bound tone's frequency editor rides directly under the
        // tone choice that selected it.
        if is_tone && matches!(entry.source, Some(InputSelection::Tone { .. })) {
            view = view.child(dial_control(Dial::Tone(id), shell, cx));
        }
    }
    if let Some(InputSelection::Process {
        pid,
        creation_time_100ns,
    }) = &entry.source
    {
        view = application_capture_section(view, snapshot, entry, (*pid, *creation_time_100ns), cx);
    }
    view
}

fn application_capture_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    identity: (u32, u64),
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    use crate::service::{ApplicationCaptureSettings, ApplicationRouteStatus};
    use crate::ui::widgets::actions::ButtonVariant;
    let variant = |selected| {
        if selected {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        }
    };
    let node = entry.id;
    let settings = entry.application_capture;
    let observed = snapshot
        .application_routes
        .iter()
        .find(|route| (route.pid, route.creation_time_100ns) == identity);
    let status = match observed.map(|route| route.status) {
        Some(ApplicationRouteStatus::Starting) => t!("Starting silent output…"),
        Some(ApplicationRouteStatus::AwaitingSession) => {
            t!("Silent output requested. The application may need to reopen its audio stream.")
        }
        Some(ApplicationRouteStatus::OnSilentEndpoint) => t!("Active on silent output"),
        Some(ApplicationRouteStatus::Unavailable) => t!("Silent output unavailable"),
        None if settings.keep_original_output => t!("Keep original output"),
        None => t!("Waiting for a live capture connected to an output"),
    };
    view = view
        .child(inspector_caption(t!("Application output")))
        .child(label(status))
        .child(
            button("application-keep-output", t!("Keep original output"))
                .variant(variant(settings.keep_original_output))
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::SetApplicationKeepOriginalOutput {
                        node,
                        keep: !settings.keep_original_output,
                    },
                )),
        )
        .child(inspector_caption(t!("Requested capture buffer")));
    #[cfg(windows)]
    {
        use moiren_windows_audio::engine_backend::StreamEndpoint;
        let actual = snapshot
            .professional_observations
            .as_ref()
            .and_then(|value| {
                value.observation.streams.iter().find_map(|stream| {
                    (stream.node == node
                        && stream.endpoint
                            == (StreamEndpoint::Application {
                                pid: identity.0,
                                creation_time_100ns: identity.1,
                            }))
                    .then(|| stream.actual_buffer_frames())
                    .flatten()
                })
            });
        let frames = actual
            .map(|frames| t!("%{frames} frames", frames = frames.get()).to_string())
            .unwrap_or_else(|| "—".into());
        view = view.child(label(t!("Actual capture buffer: %{size}", size = frames)));
    }
    for (index, frames) in std::iter::once(None)
        .chain(ApplicationCaptureSettings::BUFFER_CHOICES.map(Some))
        .enumerate()
    {
        let title = match frames {
            Some(frames) => t!("%{frames} frames", frames = frames),
            None => t!("Driver default"),
        };
        view = view.child(
            button(("application-capture-buffer", index), title)
                .variant(variant(settings.buffer_frames == frames))
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::SetApplicationCaptureBuffer { node, frames },
                )),
        );
    }
    view
}

pub(super) fn sink_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let bound_export = snapshot
        .graph
        .exports
        .iter()
        .find(|export| export.enabled && export.binding == Some(id));
    view =
        view.child(inspector_caption(t!("Output device")))
            .child(label(
                bound_export
                    .map(|export| export.name.clone())
                    .or_else(|| {
                        entry.output_endpoint_id.as_ref().map(|endpoint| {
                            crate::ui::presentation::output_name(snapshot, endpoint)
                        })
                    })
                    .unwrap_or_else(|| t!("Not bound · choose an output").into()),
            ));
    for row in binding_choices::sink_rows(snapshot, entry) {
        view = match row {
            binding_choices::BindingRow::Choice(choice) => {
                view.child(binding_choice_button(cx.entity(), choice))
            }
            binding_choices::BindingRow::SinkGroup { group, empty } => {
                view.child(binding_menu::sink_group_heading(group, empty))
            }
        };
    }
    view
}

/// The plugin picker section: the shared choice list over the service's
/// plugin library (the same entries the chip menu offers), the library's
/// scan failures so exclusions are visible, never silent, and the assigned
/// plugin's preset picker.
pub(super) fn plugin_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let assigned = entry
        .plugin
        .as_ref()
        .and_then(|assignment| snapshot.plugins.get(&assignment.id))
        .map(|plugin| plugin.descriptor.name.clone());
    view = view.child(inspector_caption(t!("Plugin"))).child(label(
        assigned.unwrap_or_else(|| t!("Not assigned · choose a plugin").into()),
    ));
    for choice in binding_choices::plugin_choices(snapshot, entry) {
        view = view.child(binding_choice_button(cx.entity(), choice));
    }
    if snapshot.plugins.failures.is_empty() {
        view = view.child(label(t!(
            "%{count} plugin(s) in the library",
            count = snapshot.plugins.len()
        )));
    } else {
        view = view.child(label(t!(
            "%{count} plugin(s), %{failed} excluded by failed scans",
            count = snapshot.plugins.len(),
            failed = snapshot.plugins.failures.len()
        )));
    }
    preset_picker(view, snapshot, entry, cx)
}

/// The assigned plugin's preset picker, under the plugin section: the
/// factory preset list the scan reported (VST2 programs today), the saved
/// state chunk a restored project may carry, and the selection edits riding
/// the same BindPlugin chain as the assignment itself.
///
/// A plugin with no scanned preset list renders only its saved state (if
/// any) — the picker never invents rows the scan did not report. Capturing
/// the current state as a new preset is a deliberate follow-up.
fn preset_picker(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    use crate::service::PluginAssignment;
    let Some(assignment) = &entry.plugin else {
        return view;
    };
    let presets = snapshot
        .plugins
        .get(&assignment.id)
        .map(|plugin| plugin.presets.as_slice())
        .unwrap_or(&[]);
    if presets.is_empty() && assignment.preset.is_none() {
        // No factory list and no saved state: nothing selectable, so the
        // section stays out of the column entirely.
        return view;
    }
    // The current selection by name: a factory program resolves through the
    // scanned list (a stale index against a changed plugin shows its
    // number), a chunk is its own thing, and neither means the plugin's
    // state as installed.
    let current = match (assignment.preset_program, assignment.preset.is_some()) {
        (Some(index), _) => presets
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| t!("Program %{index}", index = index + 1).into_owned()),
        (None, true) => t!("Saved state").into_owned(),
        (None, false) => t!("Factory default").into_owned(),
    };
    view = view
        .child(inspector_caption(t!("Preset")))
        .child(detail(&t!("Preset"), current));
    let id = entry.id;
    let rebind = |assignment: PluginAssignment| {
        edit(
            cx.entity(),
            GraphEdit::BindPlugin {
                node: id,
                assignment: Some(assignment),
                adapt_channels: None,
            },
        )
    };
    if !presets.is_empty() {
        view = view.child(
            button("preset-default", t!("Factory default"))
                .variant(
                    if assignment.preset.is_none() && assignment.preset_program.is_none() {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                )
                .on_click(rebind(PluginAssignment {
                    id: assignment.id.clone(),
                    preset: None,
                    preset_program: None,
                })),
        );
        for (index, name) in presets.iter().enumerate() {
            let index = index as u32;
            view = view.child(
                button(SharedString::from(format!("preset-{index}")), name.clone())
                    .variant(if assignment.preset_program == Some(index) {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    })
                    .on_click(rebind(PluginAssignment {
                        id: assignment.id.clone(),
                        preset: None,
                        preset_program: Some(index),
                    })),
            );
        }
    }
    if assignment.preset.is_some() {
        view = view.child(
            button("preset-discard-state", t!("Discard saved state"))
                .variant(ButtonVariant::Ghost)
                .on_click(rebind(PluginAssignment {
                    id: assignment.id.clone(),
                    preset: None,
                    preset_program: assignment.preset_program,
                })),
        );
    }
    view
}

pub(super) fn gain_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view.child(dial_control(Dial::Gain(id), shell, cx))
}

pub(super) fn pan_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    entry: &crate::service::GraphNodeState,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view.child(inspector_caption(t!("Stereo controls")))
        .child(dial_control(Dial::Pan(id), shell, cx))
        .child(stereo_controls(entry, cx))
}

pub(super) fn compressor_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    use crate::service::CompressorParameter::*;
    view.child(inspector_caption(t!("Compressor")))
        .child(dial_bank(
            shell,
            &[
                Threshold, Ratio, Knee, Attack, Release, Hold, InputGain, MakeupGain, OutputGain,
                Mix,
            ]
            .map(|p| Dial::Compressor(id, p)),
            cx,
        ))
}

/// One shared-list choice rendered as the inspector's pick button
/// (issue #119): the same entry the chip menu offers, under this panel's
/// element-id namespace.
fn binding_choice_button(
    this: Entity<StudioShell>,
    choice: binding_choices::BindingChoice,
) -> impl IntoElement {
    button(choice.target.key(), choice.label)
        .variant(ButtonVariant::Ghost)
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                match choice.action.clone() {
                    binding_choices::BindingAction::Edit(edit) => {
                        shell
                            .state
                            .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
                    }
                    binding_choices::BindingAction::ScanPlugins { force } => {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::ScanPlugins { force })
                        });
                    }
                }
                cx.notify();
            })
        })
}
