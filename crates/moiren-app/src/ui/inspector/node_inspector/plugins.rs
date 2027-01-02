//! Plugin assignment, editor launch, and preset controls for the node Inspector.

use super::*;
use crate::service::{
    AppSnapshot, GraphNodeState, PluginAssignment, PluginAvailability, PluginEntry,
    PluginScanSummary,
};
use crate::ui::presentation::plugins::{
    aux_input_summary, channel_summary, failure_kind, format_name, normalize_category,
    sandbox_error, scan_error, scan_phase_text, unsupported_reason,
};
use crate::ui::widgets::actions::ControlSize;
use crate::ui::widgets::layout::NoticeBlock;
use crate::ui::{presentation::failure_text, state::UiFailure};
use moiren_core::graph::NodeId;
use moiren_plugins::spec::PluginFormat;
use std::path::Path;

#[cfg(test)]
mod tests;

pub(super) fn plugin_section(
    shell: &StudioShell,
    snapshot: &AppSnapshot,
    entry: &GraphNodeState,
    cx: &Context<StudioShell>,
) -> Div {
    let mut section = inspector_section_body().child(inspector_caption(t!("Plugin")));
    let node = entry.id;
    let this = cx.entity();
    let scan_message = scan_phase_text(snapshot.plugin_scan.phase);
    let scanning = scan_message.is_some();
    let replacing_this = shell.library.replace_target == Some(node);

    if let Some(assignment) = &entry.plugin {
        let availability = snapshot.plugins.resolve_assignment(&assignment.id);
        let available = match availability {
            PluginAvailability::Available(plugin) => Some(plugin),
            _ => None,
        };
        section = section.child(assignment_status(assignment, availability));

        let live_status = snapshot.plugin_live.get(&node);
        let editor_open = live_status.is_some_and(|s| s.editor_open);
        let can_open_editor = live_status.is_some_and(|s| s.live && s.has_editor);
        let open_disabled_reason = if can_open_editor {
            None
        } else if live_status.is_some_and(|s| s.live && !s.has_editor) {
            Some(t!("No native editor"))
        } else {
            match available {
                Some(plugin) if !plugin.descriptor.has_editor => Some(t!("No native editor")),
                Some(_) => Some(t!("Start audio to open plugin editor")),
                None => Some(t!("Plugin is not currently available")),
            }
        };
        let open_label = if editor_open {
            t!("Close Editor")
        } else {
            t!("Open Editor")
        };
        let open_this = this.clone();
        let open_btn = button("plugin-open-editor", open_label)
            .variant(if editor_open {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            })
            .size(ControlSize::Xs)
            .full_width()
            .disabled(!can_open_editor)
            .when_some(open_disabled_reason, |btn, tip| btn.tooltip(tip))
            .on_click(move |_, _, cx| {
                if !can_open_editor {
                    return;
                }
                let request = if editor_open {
                    AppRequest::ClosePluginEditor(node)
                } else {
                    AppRequest::OpenPluginEditor(node)
                };
                open_this.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| state.dispatch(request));
                });
            });
        let replace_this = this.clone();
        let replace_btn = button(
            "plugin-replace-in-browser",
            if replacing_this {
                t!("Replacing…")
            } else {
                t!("Replace in browser")
            },
        )
        .variant(if replacing_this {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Ghost
        })
        .size(ControlSize::Xs)
        .full_width()
        .on_click(move |_, _, cx| {
            replace_this.update(cx, |shell, cx| {
                shell.open_plugin_browser_for_replace(node, cx);
            });
        });

        section = section
            .child(
                div()
                    .flex()
                    .gap(px(theme::SPACE_1))
                    .child(div().flex_1().child(open_btn))
                    .child(div().flex_1().child(replace_btn)),
            )
            .child(
                button("unbind", t!("Clear binding"))
                    .variant(ButtonVariant::Ghost)
                    .on_click(edit(cx.entity(), GraphEdit::ClearBinding(node))),
            )
            .child(preset_picker(node, assignment, available, cx))
            .when_some(
                live_status.and_then(|s| s.last_error.as_deref()),
                |section, err| section.child(picker_message("plugin-editor-error", err.to_owned())),
            );

        if available.is_none() {
            section = section
                .child(hairline())
                .child(recovery_actions(shell, scanning, cx));
        }
    } else {
        let choose_this = this.clone();
        section = section
            .child(label(t!("Not assigned · choose a plugin")))
            .child(
                button(
                    "plugin-choose-in-browser",
                    if replacing_this {
                        t!("Choosing in browser…")
                    } else {
                        t!("Choose in browser")
                    },
                )
                .variant(ButtonVariant::Secondary)
                .full_width()
                .on_click(move |_, _, cx| {
                    choose_this.update(cx, |shell, cx| {
                        shell.open_plugin_browser_for_replace(node, cx);
                    });
                }),
            );
    }

    let plugin_settings = &shell.settings.plugins;
    section
        .when_some(scan_message, |section, message| {
            section.child(picker_message("plugin-picker-scanning", message))
        })
        .when_some(plugin_settings.dispatch_error.as_ref(), |section, error| {
            section.child(picker_error(
                "plugin-picker-dispatch-error",
                t!(
                    "Could not submit the plugin request: %{error}",
                    error = failure_text(&UiFailure::Dispatch(error.clone()))
                ),
            ))
        })
        .when_some(plugin_settings.dialog_error.as_deref(), |section, error| {
            section.child(picker_error(
                "plugin-picker-dialog-error",
                t!("Could not open the plugin picker: %{error}", error = error),
            ))
        })
        .when_some(snapshot.plugin_scan.result.as_ref(), |section, result| {
            section.when_some(
                match result {
                    PluginScanSummary::Error { cause } => Some(t!(
                        "Plugin scan failed: %{error}",
                        error = scan_error(cause)
                    )),
                    _ => None,
                },
                |section, error| section.child(picker_error("plugin-picker-scan-error", error)),
            )
        })
}

fn assignment_status(
    assignment: &PluginAssignment,
    availability: PluginAvailability<'_>,
) -> impl IntoElement {
    let fallback = || assigned_name(&assignment.id);
    let (id, name, status, detail_line, reason) = match availability {
        PluginAvailability::Available(plugin) => {
            let d = &plugin.descriptor;
            let meta = plugin_metadata(
                &d.vendor,
                d.format,
                &channel_summary(d),
                &normalize_category(d).label(),
            );
            (
                "plugin-assignment-available",
                d.name.clone().into(),
                t!("Available"),
                Some(meta),
                None,
            )
        }
        PluginAvailability::Unknown => (
            "plugin-assignment-unknown",
            fallback(),
            t!("The assigned plugin has not been verified"),
            None,
            None,
        ),
        PluginAvailability::OutOfScope => (
            "plugin-assignment-out-of-scope",
            fallback(),
            t!("The assigned plugin is outside the scan locations"),
            None,
            None,
        ),
        PluginAvailability::Missing => (
            "plugin-assignment-missing",
            fallback(),
            t!("The assigned plugin file is missing"),
            None,
            None,
        ),
        PluginAvailability::Quarantined(problem) => (
            "plugin-assignment-quarantined",
            fallback(),
            t!("The assigned plugin was quarantined during scanning"),
            None,
            Some(sandbox_error(&problem.error)),
        ),
        PluginAvailability::Unsupported(plugin) => (
            "plugin-assignment-unsupported",
            named_or_else(&plugin.identity.name, fallback),
            t!("The assigned plugin has unsupported audio buses"),
            None,
            Some(unsupported_reason(&plugin.reason)),
        ),
        PluginAvailability::ProbeFailed(problem) => (
            "plugin-assignment-probe-failed",
            match &problem.kind {
                crate::service::PluginProbeFailureKind::Class { identity, .. }
                    if !identity.name.is_empty() =>
                {
                    identity.name.clone().into()
                }
                _ => fallback(),
            },
            t!("The assigned plugin could not be verified during scanning"),
            None,
            Some(failure_kind(&problem.kind)),
        ),
    };
    // The declared sidechain / aux input buses (design 27 §3.2) ride under
    // the assignment's channel summary: the main pair's width above, each
    // extra input by name, reported role and native width here. A plugin
    // without extra inputs shows no bus block at all.
    let buses = match availability {
        PluginAvailability::Available(plugin) => aux_input_summary(&plugin.descriptor),
        _ => Vec::new(),
    };
    div()
        .id("plugin-assignment")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_0_5))
        .child(heading(name).min_w_0())
        .children(detail_line.map(|meta| label(meta).min_w_0().truncate()))
        .when(!buses.is_empty(), |block| {
            block.child(inspector_caption(t!("Sidechain / aux inputs")))
        })
        .children(buses.iter().enumerate().map(|(index, (name, value))| {
            // Each row's accessible name is its visible text, so a
            // test reads exactly what a viewer sees.
            detail(name.as_str(), value.clone())
                .id(SharedString::from(format!("plugin-bus-{index}")))
                .aria_label(format!("{name}: {value}"))
                .gpui_test_observe()
        }))
        .child(picker_message(id, status))
        .children(reason.map(label))
        .gpui_test_observe()
}

fn plugin_metadata(vendor: &str, format: PluginFormat, channels: &str, category: &str) -> String {
    let format = format_name(format);
    [
        Some(vendor).filter(|v| !v.is_empty()),
        Some(format.as_ref()),
        Some(channels),
        Some(category).filter(|c| !c.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

// Old projects can retain an assignment without readable metadata for the
// class. Show its module name when present, without leaking the storage key.
fn assigned_name(id: &str) -> SharedString {
    let module = id.split_once('|').and_then(|(_, class_and_module)| {
        #[cfg(windows)]
        let parts = class_and_module.rsplit_once('|');
        #[cfg(not(windows))]
        let parts = class_and_module.split_once('|');
        parts.map(|(_, module)| Path::new(module))
    });
    module
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned().into())
        .unwrap_or_else(|| t!("Assigned plugin").into())
}

fn named_or_else(name: &str, fallback: impl FnOnce() -> SharedString) -> SharedString {
    if name.is_empty() {
        fallback()
    } else {
        name.to_owned().into()
    }
}

fn picker_message(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    label(text.clone())
        .id(id)
        .aria_label(text)
        .gpui_test_observe()
}

fn picker_error(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id)
        .aria_label(text.clone())
        .child(NoticeBlock::danger().body(text))
        .gpui_test_observe()
}

fn recovery_actions(shell: &StudioShell, scanning: bool, cx: &Context<StudioShell>) -> Div {
    let this = cx.entity();
    let importing = scanning || shell.plugin_import_pending(cx);
    inspector_section_body()
        .gap(px(theme::SPACE_0_5))
        .child(
            button("plugin-scan-now", t!("Scan now"))
                .variant(ButtonVariant::Ghost)
                .full_width()
                .justify_start()
                .disabled(importing)
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.request_plugin_action(
                                AppRequest::ScanPlugins { force: false },
                                cx,
                            );
                        });
                    }
                }),
        )
        .child(
            button("plugin-manage-locations", t!("Manage plugin locations"))
                .variant(ButtonVariant::Ghost)
                .full_width()
                .justify_start()
                .on_click(move |_, window, cx| {
                    this.update(cx, |shell, cx| shell.open_plugin_settings(window, cx));
                }),
        )
}

/// The current saved selection stays visible when its factory list is unavailable.
fn preset_picker(
    node: NodeId,
    assignment: &PluginAssignment,
    available: Option<&PluginEntry>,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let presets = available.map_or(&[][..], |plugin| plugin.presets.as_slice());
    let current = match (assignment.preset_program, assignment.preset.is_some()) {
        (Some(index), _) => presets
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| t!("Program %{index}", index = u64::from(index) + 1).into_owned()),
        (None, true) => t!("Saved state").into_owned(),
        (None, false) => t!("Factory default").into_owned(),
    };
    let is_factory_default = assignment.preset.is_none() && assignment.preset_program.is_none();
    let rebind = |preset_program: Option<u32>, skip_if_active: bool| {
        let this = cx.entity();
        let assigned_id = assignment.id.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            if skip_if_active {
                return;
            }
            this.update(cx, |shell, cx| {
                let edit = preset_rebind_edit(
                    &shell.state.read(cx).snapshot,
                    node,
                    &assigned_id,
                    preset_program,
                );
                if let Some(edit) = edit {
                    shell
                        .state
                        .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
                    cx.notify();
                }
            });
        }
    };
    div()
        .id("plugin-presets")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_0_5))
        .child(
            div()
                .id("plugin-preset-selection")
                .aria_label(current.clone())
                .child(detail(&t!("Preset"), current))
                .gpui_test_observe(),
        )
        .when(!presets.is_empty(), |view| {
            view.child(
                ActionButton::menu_item(
                    "preset-default",
                    t!("Factory default"),
                    Some(is_factory_default),
                )
                .on_click(rebind(None, is_factory_default)),
            )
            .children(presets.iter().enumerate().map(|(index, name)| {
                let program = Some(index as u32);
                let active = assignment.preset.is_none() && assignment.preset_program == program;
                ActionButton::menu_item(
                    SharedString::from(format!("preset-{index}")),
                    name.clone(),
                    Some(active),
                )
                .on_click(rebind(program, active))
            }))
        })
        .when(assignment.preset.is_some(), |view| {
            view.child(
                button("preset-discard-state", t!("Discard saved state"))
                    .variant(ButtonVariant::Ghost)
                    .on_click(rebind(assignment.preset_program, false)),
            )
        })
        .gpui_test_observe()
}

/// Builds a preset-selection edit unless the node's live assignment already
/// holds the exact requested factory state (no saved state blob and matching
/// program index).
fn preset_rebind_edit(
    snapshot: &AppSnapshot,
    node: NodeId,
    assigned_id: &str,
    preset_program: Option<u32>,
) -> Option<GraphEdit> {
    let current = snapshot.graph.node(node)?.plugin.as_ref()?;
    if current.id == assigned_id
        && current.preset.is_none()
        && current.preset_program == preset_program
    {
        return None;
    }
    Some(GraphEdit::BindPlugin {
        node,
        assignment: Some(PluginAssignment {
            id: assigned_id.to_owned(),
            preset: None,
            preset_program,
        }),
        adapt_channels: None,
    })
}

pub(crate) fn plugin_bind_edit(
    snapshot: &AppSnapshot,
    node: NodeId,
    id: &str,
) -> Option<GraphEdit> {
    let entry = snapshot.graph.node(node)?;
    let plugin = snapshot.plugins.get(id)?;
    // Re-picking the same plugin keeps the saved state, including aliases of
    // the same module. A second, distinct install starts with factory state.
    let assignment = entry
        .plugin
        .as_ref()
        .filter(|saved| {
            snapshot
                .plugins
                .get(&saved.id)
                .is_some_and(|entry| std::ptr::eq(entry, plugin))
        })
        .cloned()
        .unwrap_or_else(|| PluginAssignment {
            id: id.to_owned(),
            preset: None,
            preset_program: None,
        });
    let width = plugin.descriptor.channels() as usize;
    let current = snapshot.graph.graph.get_node(node).ok()?.channels();
    let adapt_channels =
        (width > 0 && width != current && !edges_strand(snapshot, node, width)).then_some(width);
    Some(GraphEdit::BindPlugin {
        node,
        assignment: Some(assignment),
        adapt_channels,
    })
}

// A wired node whose routes cannot follow still binds without resizing. The
// service presents its preparation fault and preserves the edited routes.
fn edges_strand(snapshot: &AppSnapshot, node: NodeId, width: usize) -> bool {
    let graph = &snapshot.graph.graph;
    graph.edges().iter().any(|edge| {
        let far_port = if edge.src() == node {
            edge.dst_port()
        } else if edge.dst() == node {
            edge.src_port()
        } else {
            return false;
        };
        graph
            .get_port(far_port)
            .is_ok_and(|far| far.channels() != width)
    })
}
