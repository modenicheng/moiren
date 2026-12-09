//! Plugin assignment and library search for the node Inspector.

use super::*;
use crate::service::{
    AppSnapshot, GraphNodeState, PluginAssignment, PluginAvailability, PluginEntry,
    PluginImportKind, PluginProbeFailureKind, PluginScanPhase, PluginScanSummary,
    PluginUnsupported,
};
use crate::ui::presentation::plugins::{
    channel_summary, class_matches, descriptor_matches, failure_kind, format_name, sandbox_error,
    scan_error, unsupported_reason,
};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, scroll_region};
use crate::ui::{presentation::failure_text, state::UiFailure};
use gpui_kit::base::ScrollbarAxis;
use moiren_core::graph::NodeId;
use moiren_plugins::spec::PluginFormat;
use std::path::Path;

#[cfg(test)]
mod tests;

const RESULT_ROW_HEIGHT: f32 = 56.;
const VISIBLE_RESULTS: usize = 3;

enum ResultRow {
    Usable(String),
    Unsupported(usize),
}

pub(super) fn plugin_section(
    shell: &StudioShell,
    snapshot: &AppSnapshot,
    entry: &GraphNodeState,
    cx: &Context<StudioShell>,
) -> Div {
    let mut section = inspector_section_body().child(inspector_caption(t!("Plugin")));
    let available = if let Some(assignment) = &entry.plugin {
        let availability = snapshot.plugins.resolve_assignment(&assignment.id);
        section = section
            .child(assignment_status(assignment, availability))
            .child(
                button("unbind", t!("Clear binding"))
                    .variant(ButtonVariant::Ghost)
                    .on_click(edit(cx.entity(), GraphEdit::ClearBinding(entry.id))),
            );
        let available = match availability {
            PluginAvailability::Available(plugin) => Some(plugin),
            _ => None,
        };
        section = section.child(preset_picker(entry.id, assignment, available, cx));
        available
    } else {
        section = section.child(label(t!("Not assigned · choose a plugin")));
        None
    };
    let filter = shell.inspector.plugin_format;
    let query = shell
        .inspector
        .plugin_search
        .read(cx)
        .value()
        .trim()
        .to_lowercase();
    let matches_format = |format| filter.is_none_or(|selected| selected == format);
    let usable = snapshot.plugins.entries().filter_map(|(id, plugin)| {
        let descriptor = &plugin.descriptor;
        (matches_format(descriptor.format) && descriptor_matches(descriptor, &query))
            .then(|| ResultRow::Usable(id.to_owned()))
    });
    let unsupported = snapshot
        .plugins
        .unsupported()
        .iter()
        .enumerate()
        .filter_map(|(index, plugin)| {
            (matches_format(plugin.identity.format) && class_matches(&plugin.identity, &query))
                .then_some(ResultRow::Unsupported(index))
        });
    let rows: Vec<_> = usable.chain(unsupported).collect();
    let has_usable = matches!(rows.first(), Some(ResultRow::Usable(_)));
    let scan_message = match snapshot.plugin_scan.phase {
        PluginScanPhase::Idle => None,
        PluginScanPhase::Discovering => Some(t!("Discovering plugin files…")),
        PluginScanPhase::Scanning => Some(t!("Scanning plugins…")),
        PluginScanPhase::Cancelling => Some(t!("Cancelling plugin scan…")),
    };
    let scanning = scan_message.is_some();

    section = section
        .child(hairline())
        .child(
            component::input::Input::new(&shell.inspector.plugin_search)
                .id("plugin-search")
                .bg(theme::controls::RAISED)
                .text_color(theme::TEXT)
                .border_color(theme::BORDER),
        )
        .child(format_filters(filter, cx));
    if let Some(message) = scan_message {
        section = section.child(picker_message("plugin-picker-scanning", message));
    } else if snapshot.plugins.is_empty() && snapshot.plugins.unsupported().is_empty() {
        section = section.child(picker_message(
            "plugin-picker-empty",
            t!("No plugins found"),
        ));
    } else if rows.is_empty() {
        section = section.child(picker_message(
            "plugin-picker-no-matches",
            t!("No matching plugins"),
        ));
    } else if !has_usable {
        section = section.child(picker_message(
            "plugin-picker-incompatible",
            t!("Only incompatible plugins match"),
        ));
    }
    if !rows.is_empty() {
        let library = snapshot.plugins.clone();
        let node = entry.id;
        let selected = available.map(|plugin| plugin.descriptor.stable_id());
        let scroll = &shell.inspector.plugin_scroll;
        let base_scroll = scroll.0.borrow().base_handle.clone();
        let this = cx.entity();
        let height = RESULT_ROW_HEIGHT * rows.len().min(VISIBLE_RESULTS) as f32;
        let list = uniform_list("plugin-picker-results", rows.len(), move |range, _, _| {
            range
                .map(|index| match &rows[index] {
                    ResultRow::Usable(id) => {
                        let plugin = library
                            .get(id)
                            .expect("result belongs to the captured library");
                        usable_row(
                            this.clone(),
                            node,
                            id,
                            plugin,
                            selected.as_ref() == Some(id),
                        )
                        .into_any_element()
                    }
                    ResultRow::Unsupported(index) => {
                        unsupported_row(*index, &library.unsupported()[*index]).into_any_element()
                    }
                })
                .collect()
        })
        .track_scroll(scroll)
        .on_scroll_wheel(notify_owner(cx.entity()))
        .h(px(height))
        .w_full();
        section = section.child(
            scroll_region(
                "scrollbar-plugin-picker",
                &base_scroll,
                ScrollbarAxis::Vertical,
                list,
            )
            .flex_none(),
        );
    }
    let plugin_settings = &shell.settings.plugins;
    section
        .child(recovery_actions(shell, scanning, cx))
        .when_some(plugin_settings.dispatch_error.as_ref(), |section, error| {
            section.child(picker_message(
                "plugin-picker-dispatch-error",
                t!(
                    "Could not submit the plugin request: %{error}",
                    error = failure_text(&UiFailure::Dispatch(error.clone()))
                ),
            ))
        })
        .when_some(plugin_settings.dialog_error.as_deref(), |section, error| {
            section.child(picker_message(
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
                |section, error| section.child(picker_message("plugin-picker-scan-error", error)),
            )
        })
}

fn assignment_status(
    assignment: &PluginAssignment,
    availability: PluginAvailability<'_>,
) -> impl IntoElement {
    let fallback = || assigned_name(&assignment.id);
    let (id, name, status, reason) = match availability {
        PluginAvailability::Available(plugin) => (
            "plugin-assignment-available",
            plugin.descriptor.name.clone().into(),
            t!("Available"),
            None,
        ),
        PluginAvailability::Unknown => (
            "plugin-assignment-unknown",
            fallback(),
            t!("The assigned plugin has not been verified"),
            None,
        ),
        PluginAvailability::OutOfScope => (
            "plugin-assignment-out-of-scope",
            fallback(),
            t!("The assigned plugin is outside the scan locations"),
            None,
        ),
        PluginAvailability::Missing => (
            "plugin-assignment-missing",
            fallback(),
            t!("The assigned plugin file is missing"),
            None,
        ),
        PluginAvailability::Quarantined(problem) => (
            "plugin-assignment-quarantined",
            fallback(),
            t!("The assigned plugin was quarantined during scanning"),
            Some(sandbox_error(&problem.error)),
        ),
        PluginAvailability::Unsupported(plugin) => (
            "plugin-assignment-unsupported",
            named_or_else(&plugin.identity.name, fallback),
            t!("The assigned plugin has unsupported audio buses"),
            Some(unsupported_reason(&plugin.reason)),
        ),
        PluginAvailability::ProbeFailed(problem) => (
            "plugin-assignment-probe-failed",
            match &problem.kind {
                PluginProbeFailureKind::Class { identity, .. } if !identity.name.is_empty() => {
                    identity.name.clone().into()
                }
                _ => fallback(),
            },
            t!("The assigned plugin could not be verified during scanning"),
            Some(failure_kind(&problem.kind)),
        ),
    };
    div()
        .id("plugin-assignment")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_0_5))
        .child(heading(name).min_w_0())
        .child(picker_message(id, status))
        .children(reason.map(label))
        .gpui_test_observe()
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

fn format_filters(filter: Option<PluginFormat>, cx: &Context<StudioShell>) -> Div {
    let this = cx.entity();
    div().flex().flex_wrap().gap(px(theme::SPACE_0_5)).children(
        [
            ("plugin-format-all", None),
            ("plugin-format-vst3", Some(PluginFormat::Vst3)),
            ("plugin-format-clap", Some(PluginFormat::Clap)),
            ("plugin-format-vst2", Some(PluginFormat::Vst2)),
        ]
        .map(|(id, format)| {
            let this = this.clone();
            let text: SharedString = format.map_or_else(
                || t!("All formats").into(),
                |format| format_name(format).into(),
            );
            button(id, text)
                .variant(if filter == format {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        if shell.inspector.plugin_format != format {
                            shell.inspector.plugin_format = format;
                            shell
                                .inspector
                                .plugin_scroll
                                .0
                                .borrow()
                                .base_handle
                                .set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    });
                })
        }),
    )
}

fn usable_row(
    this: Entity<StudioShell>,
    node: NodeId,
    id: &str,
    plugin: &PluginEntry,
    current: bool,
) -> impl IntoElement {
    let id = id.to_owned();
    let descriptor = &plugin.descriptor;
    let channels = channel_summary(descriptor);
    let metadata = plugin_metadata(&descriptor.vendor, descriptor.format, Some(&channels));
    plugin_row(
        format!("bind-plugin-{id}"),
        descriptor.name.clone().into(),
        metadata,
        None,
        current,
    )
    .on_click(move |_, _, cx| {
        this.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                if let Some(edit) = plugin_bind_edit(&state.snapshot, node, &id) {
                    state.dispatch(AppRequest::EditGraph(edit));
                }
            });
            cx.notify();
        });
    })
}

fn unsupported_row(index: usize, plugin: &PluginUnsupported) -> impl IntoElement {
    let identity = &plugin.identity;
    let name = named_or_else(&identity.name, || {
        identity.module.file_name().map_or_else(
            || t!("Unknown").into(),
            |name| name.to_string_lossy().into_owned().into(),
        )
    });
    plugin_row(
        format!("unsupported-plugin-{index}"),
        name,
        plugin_metadata(&identity.vendor, identity.format, None),
        Some(unsupported_reason(&plugin.reason)),
        false,
    )
}

fn plugin_metadata(vendor: &str, format: PluginFormat, channels: Option<&str>) -> String {
    let format = format_name(format);
    [
        Some(vendor).filter(|vendor| !vendor.is_empty()),
        Some(format.as_ref()),
        channels,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

// A picker row is one button with independently truncatable title and metadata.
// Disabled rows explain their incompatibility in the same reading order.
fn plugin_row(
    id: String,
    name: SharedString,
    metadata: String,
    reason: Option<String>,
    current: bool,
) -> base::Button {
    let disabled = reason.is_some();
    let explanation =
        reason.map(|reason| t!("Unsupported · %{reason}", reason = reason).into_owned());
    let mut description = format!("{name}\n{metadata}");
    if let Some(explanation) = &explanation {
        description.push('\n');
        description.push_str(explanation);
    }
    base::Button::new(SharedString::from(id))
        .accessibility_label(description.clone())
        .aria_selected(current)
        .disabled(disabled)
        .w_full()
        .h(px(RESULT_ROW_HEIGHT))
        .flex_none()
        .justify_start()
        .rounded(px(theme::RADIUS_SM))
        .border_1()
        .border_color(if current {
            theme::controls::FOCUS
        } else {
            theme::controls::TRANSPARENT
        })
        .px(px(theme::SPACE_2))
        .py(px(theme::SPACE_1))
        .text_color(theme::TEXT)
        .when(current, |row| row.bg(theme::controls::RAISED))
        .when(!disabled, |row| {
            row.cursor_pointer()
                .hover(|row| row.bg(theme::controls::RAISED))
                .focus_visible(|row| row.border_color(theme::controls::FOCUS))
        })
        .tooltip(move |window, cx| {
            component::tooltip::Tooltip::new(description.clone()).build(window, cx)
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::TEXT_SM))
                        .child(name),
                )
                .child(label(metadata).min_w_0().truncate())
                .children(
                    explanation
                        .map(|text| label(text).min_w_0().truncate().text_color(theme::WARNING)),
                ),
        )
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
        .children(
            [
                (
                    "plugin-import-file",
                    t!("Import plugin files…"),
                    PluginImportKind::File,
                ),
                (
                    "plugin-import-package",
                    t!("Import VST3 bundles…"),
                    PluginImportKind::Vst3Bundle,
                ),
            ]
            .map(|(id, text, kind)| {
                let this = this.clone();
                button(id, text)
                    .variant(ButtonVariant::Ghost)
                    .full_width()
                    .justify_start()
                    .disabled(importing)
                    .on_click(move |_, window, cx| {
                        this.update(cx, |shell, cx| shell.import_plugin_paths(kind, window, cx));
                    })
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
    let rebind = |preset_program| {
        edit(
            cx.entity(),
            GraphEdit::BindPlugin {
                node,
                assignment: Some(PluginAssignment {
                    id: assignment.id.clone(),
                    preset: None,
                    preset_program,
                }),
                adapt_channels: None,
            },
        )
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
                button("preset-default", t!("Factory default"))
                    .variant(
                        if assignment.preset.is_none() && assignment.preset_program.is_none() {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        },
                    )
                    .on_click(rebind(None)),
            )
            .children(presets.iter().enumerate().map(|(index, name)| {
                let program = Some(index as u32);
                button(SharedString::from(format!("preset-{index}")), name.clone())
                    .variant(if assignment.preset_program == program {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    })
                    .on_click(rebind(program))
            }))
        })
        .when(assignment.preset.is_some(), |view| {
            view.child(
                button("preset-discard-state", t!("Discard saved state"))
                    .variant(ButtonVariant::Ghost)
                    .on_click(rebind(assignment.preset_program)),
            )
        })
        .gpui_test_observe()
}

fn plugin_bind_edit(snapshot: &AppSnapshot, node: NodeId, id: &str) -> Option<GraphEdit> {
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
