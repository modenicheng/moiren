//! Settings controls and snapshot projection for the plugin scanner.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::{
    Disableable as _,
    input::{Input, InputState},
    progress::Progress,
    switch::Switch,
};

use super::*;
use crate::service::{
    AppSnapshot, DispatchError, PluginImportKind, PluginScanConfig, PluginScanPhase,
    PluginScanSummary,
};
use crate::ui::presentation::{failure_text, plugins::scan_error};
use crate::ui::state::UiFailure;

mod library;

pub(crate) struct PluginSettingsState {
    pub(crate) search: Entity<InputState>,
    pub(crate) dispatch_error: Option<DispatchError>,
    pub(crate) dialog_error: Option<String>,
    pub(crate) page_scroll: ScrollHandle,
    library_scroll: UniformListScrollHandle,
    filter: library::Filter,
    default_folders_open: bool,
}

impl PluginSettingsState {
    pub(crate) fn new(search: Entity<InputState>) -> Self {
        Self {
            search,
            dispatch_error: None,
            dialog_error: None,
            page_scroll: ScrollHandle::new(),
            library_scroll: UniformListScrollHandle::new(),
            filter: library::Filter::All,
            default_folders_open: false,
        }
    }

    fn library_scroll(&self) -> ScrollHandle {
        self.library_scroll.0.borrow().base_handle.clone()
    }
}

#[derive(PartialEq)]
pub(super) struct PluginSettingsKey {
    search: SharedString,
    filter: library::Filter,
    default_folders_open: bool,
    library_scroll: Pixels,
    import_pending: bool,
    scan_pending: bool,
    dispatch_error: Option<DispatchError>,
    dialog_error: Option<String>,
    save_error: Option<String>,
}

pub(super) fn key(shell: &StudioShell, cx: &App) -> PluginSettingsKey {
    let state = &shell.settings.plugins;
    PluginSettingsKey {
        search: state.search.read(cx).value(),
        filter: state.filter,
        default_folders_open: state.default_folders_open,
        library_scroll: state.library_scroll().offset().y,
        import_pending: shell.plugin_import_pending(cx),
        scan_pending: shell.plugin_scan_action_pending(cx),
        dispatch_error: state.dispatch_error.clone(),
        dialog_error: state.dialog_error.clone(),
        save_error: shell.preferences.plugin_save_error(),
    }
}

pub(super) fn observe_search(
    owner: &Entity<StudioShell>,
    cx: &mut Context<SettingsPanelHost>,
) -> Subscription {
    let state = &owner.read(cx).settings.plugins;
    let scroll = state.library_scroll();
    let search = state.search.clone();
    let mut value = search.read(cx).value();
    cx.observe(&search, move |host, input, cx| {
        let next = input.read(cx).value();
        if next != value {
            value = next;
            scroll.set_offset(point(px(0.), px(0.)));
        }
        host.notify_nested(cx);
    })
}

pub(super) fn page(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    let snapshot = &shell.state.read(cx).snapshot;
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_4))
        .child(heading(t!("Plugins")))
        .child(scan_card(shell, snapshot, cx))
        .child(paths_card(shell, snapshot, cx))
        .child(library::card(shell, Arc::clone(&snapshot.plugins), cx))
}

fn scan_card(shell: &StudioShell, snapshot: &AppSnapshot, cx: &Context<StudioShell>) -> Div {
    let scan = &snapshot.plugin_scan;
    let busy = scan.phase != PluginScanPhase::Idle;
    let start_disabled = busy || shell.plugin_import_pending(cx);
    let library = &snapshot.plugins;
    let counts = [
        (
            t!("Usable plugins: %{count}", count = library.len()),
            theme::SIGNAL_DEVICE,
        ),
        (
            t!(
                "Unsupported plugins: %{count}",
                count = library.unsupported().len()
            ),
            theme::TEXT_MUTED,
        ),
        (
            t!(
                "Probe failures: %{count}",
                count = library.probe_failures().len()
            ),
            theme::DANGER,
        ),
        (
            t!(
                "Quarantined modules: %{count}",
                count = library.quarantined().len()
            ),
            theme::DANGER,
        ),
    ];
    let action = |id, text, request, disabled| {
        request_button(
            shell.chrome.density,
            id,
            text,
            request,
            disabled,
            cx.entity(),
        )
    };
    let scans = button_row()
        .child(
            action(
                "settings-plugins-scan",
                t!("Scan updates"),
                AppRequest::ScanPlugins { force: false },
                start_disabled,
            )
            .variant(ButtonVariant::Primary),
        )
        .child(action(
            "settings-plugins-force",
            t!("Force full rescan"),
            AppRequest::ScanPlugins { force: true },
            start_disabled,
        ))
        .when(busy, |row| {
            row.child(action(
                "settings-plugins-cancel",
                t!("Cancel scan"),
                AppRequest::CancelPluginScan,
                scan.phase == PluginScanPhase::Cancelling || shell.plugin_scan_action_pending(cx),
            ))
        });
    let imports = button_row().children(
        [
            (
                "settings-plugins-import-file",
                t!("Import plugin files…"),
                PluginImportKind::File,
            ),
            (
                "settings-plugins-import-bundle",
                t!("Import VST3 bundles…"),
                PluginImportKind::Vst3Bundle,
            ),
            (
                "settings-plugins-import-folder",
                t!("Add plugin folders…"),
                PluginImportKind::Directory,
            ),
        ]
        .map(|(id, title, kind)| {
            let this = cx.entity();
            button(id, title)
                .density(shell.chrome.density)
                .size(ControlSize::Small)
                .disabled(start_disabled)
                .on_click(move |_, window, cx| {
                    this.update(cx, |shell, cx| shell.import_plugin_paths(kind, window, cx));
                })
        }),
    );
    let phase = match scan.phase {
        PluginScanPhase::Discovering => Some(t!("Discovering plugin files…")),
        PluginScanPhase::Scanning => Some(t!("Scanning plugins…")),
        PluginScanPhase::Cancelling => Some(t!("Cancelling plugin scan…")),
        PluginScanPhase::Idle => None,
    };
    let progress = scan.progress.map(|progress| {
        let text = t!(
            "%{settled} / %{total} files processed · %{hits} from cache",
            settled = progress.settled_files,
            total = progress.total_files,
            hits = progress.cache_hits
        );
        let percent = if progress.total_files == 0 {
            100.
        } else {
            100. * progress.settled_files as f32 / progress.total_files as f32
        };
        (text, percent)
    });
    let mut body = stack()
        .child(button_row().children(counts.map(|(text, color)| badge(text, color))))
        .child(scans)
        .child(imports)
        .children(phase.map(|text| feedback("settings-plugins-phase", text, theme::TEXT_MUTED)))
        .when_some(progress, |body, (text, percent)| {
            body.child(
                Progress::new("settings-plugins-progress")
                    .color(theme::controls::FOCUS)
                    .value(percent)
                    .accessibility_label(text.clone()),
            )
            .child(feedback(
                "settings-plugins-progress-counts",
                text,
                theme::TEXT_MUTED,
            ))
        });
    body = match &scan.result {
        Some(PluginScanSummary::Completed { .. }) => body.child(feedback(
            "settings-plugins-scan-result",
            t!("Plugin scan completed"),
            theme::TEXT_MUTED,
        )),
        Some(PluginScanSummary::Cancelled) => body.child(feedback(
            "settings-plugins-scan-result",
            t!("Plugin scan cancelled"),
            theme::TEXT_MUTED,
        )),
        Some(PluginScanSummary::Error { cause }) => body.child(feedback(
            "settings-plugins-scan-result",
            t!("Plugin scan failed: %{error}", error = scan_error(cause)),
            theme::DANGER,
        )),
        None => body,
    };
    let state = &shell.settings.plugins;
    group(
        t!("Plugin scan"),
        body.when_some(state.dispatch_error.as_ref(), |body, error| {
            body.child(feedback(
                "settings-plugins-dispatch-error",
                t!(
                    "Could not submit the plugin request: %{error}",
                    error = failure_text(&UiFailure::Dispatch(error.clone()))
                ),
                theme::DANGER,
            ))
        })
        .when_some(state.dialog_error.as_deref(), |body, error| {
            body.child(feedback(
                "settings-plugins-dialog-error",
                t!("Could not open the plugin picker: %{error}", error = error),
                theme::DANGER,
            ))
        })
        .when_some(shell.preferences.plugin_save_error(), |body, error| {
            body.child(feedback(
                "settings-plugins-save-error",
                t!(
                    "Could not save plugin scan locations: %{error}",
                    error = error
                ),
                theme::DANGER,
            ))
        }),
    )
    .pb(px(theme::SPACE_3))
}

fn paths_card(shell: &StudioShell, snapshot: &AppSnapshot, cx: &Context<StudioShell>) -> Div {
    let config = &snapshot.plugin_scan_config;
    let defaults = snapshot.plugins.scope().default_folders();
    let pending =
        snapshot.plugin_scan.phase != PluginScanPhase::Idle || shell.plugin_import_pending(cx);
    let defaults_open = shell.settings.plugins.default_folders_open;
    let this = cx.entity();
    let toggle = t!("Scan system plugin folders");
    let system_folders = row(
        &toggle,
        Switch::new("settings-plugins-use-default-folders")
            .accessibility_label(toggle.clone())
            .checked(config.use_default_folders)
            .disabled(pending)
            .on_click(move |checked, _, cx| {
                this.update(cx, |shell, cx| {
                    edit_config(shell, cx, |config| config.use_default_folders = *checked);
                });
            }),
    );
    let this = cx.entity();
    let body = stack()
        .child(system_folders)
        .when(config.use_default_folders, |body| {
            body.child(
                button(
                    "settings-plugins-default-folders",
                    if defaults_open {
                        t!("Hide system folders")
                    } else {
                        t!("Show system folders")
                    },
                )
                .density(shell.chrome.density)
                .size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.settings.plugins.default_folders_open =
                            !shell.settings.plugins.default_folders_open;
                        cx.notify();
                    });
                }),
            )
            .when(defaults_open, |body| {
                body.child(
                    stack()
                        .when(defaults.is_empty(), |list| {
                            list.child(label(t!("No system folders are available")))
                        })
                        .children(defaults.iter().enumerate().map(|(index, path)| {
                            path_text(
                                SharedString::from(format!("settings-plugin-default-path-{index}")),
                                path,
                            )
                            .gpui_test_observe()
                        })),
                )
            })
        })
        .child(hairline())
        .child(configured_paths(
            shell.chrome.density,
            PathKind::Folder,
            &config.folders,
            pending,
            cx,
        ))
        .child(hairline())
        .child(configured_paths(
            shell.chrome.density,
            PathKind::Import,
            &config.files,
            pending,
            cx,
        ));
    group(t!("Plugin scan locations"), body).pb(px(theme::SPACE_3))
}

#[derive(Clone, Copy)]
enum PathKind {
    Folder,
    Import,
}

fn configured_paths(
    density: Density,
    kind: PathKind,
    paths: &[PathBuf],
    pending: bool,
    cx: &Context<StudioShell>,
) -> Div {
    let (id, title, empty) = match kind {
        PathKind::Folder => (
            "settings-plugin-folder",
            t!("Custom folders"),
            t!("No custom folders"),
        ),
        PathKind::Import => (
            "settings-plugin-import",
            t!("Imported files and bundles"),
            t!("No imported files or bundles"),
        ),
    };
    stack()
        .child(group_title(title))
        .when(paths.is_empty(), |list| list.child(label(empty)))
        .children(paths.iter().enumerate().map(|(index, path)| {
            let this = cx.entity();
            let text = t!("Remove %{path}", path = path.display());
            let tooltip = t!("Remove");
            let remove_path = path.clone();
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(
                    path_text(SharedString::from(format!("{id}-{index}")), path)
                        .flex_1()
                        .gpui_test_observe(),
                )
                .child(
                    button(SharedString::from(format!("{id}-remove-{index}")), text)
                        .icon(ActionIcon::Trash)
                        .icon_only()
                        .tooltip(tooltip)
                        .density(density)
                        .size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .disabled(pending)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                edit_config(shell, cx, |config| {
                                    let paths = match kind {
                                        PathKind::Folder => &mut config.folders,
                                        PathKind::Import => &mut config.files,
                                    };
                                    paths.retain(|path| path != &remove_path);
                                });
                            });
                        }),
                )
        }))
}

fn edit_config(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
    edit: impl FnOnce(&mut PluginScanConfig),
) {
    if shell.plugin_import_pending(cx)
        || shell.state.read(cx).snapshot.plugin_scan.phase != PluginScanPhase::Idle
    {
        return;
    }
    let current = Arc::clone(&shell.state.read(cx).snapshot.plugin_scan_config);
    let mut config = (*current).clone();
    edit(&mut config);
    if config != *current {
        shell.request_plugin_action(AppRequest::SetPluginScanConfig(config), cx);
    }
}

fn request_button(
    density: Density,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    request: AppRequest,
    disabled: bool,
    this: Entity<StudioShell>,
) -> ActionButton {
    button(id, text)
        .density(density)
        .size(ControlSize::Small)
        .disabled(disabled)
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.request_plugin_action(request.clone(), cx)
            });
        })
}

fn stack() -> Div {
    div().flex().flex_col().gap(px(theme::SPACE_2))
}

fn button_row() -> Div {
    div().flex().flex_wrap().gap(px(theme::SPACE_2))
}

fn path_text(id: impl Into<ElementId>, path: &Path) -> Stateful<Div> {
    text_with_tooltip(id, path.to_string_lossy().into_owned())
}

fn text_with_tooltip(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::TEXT_MUTED)
        .aria_label(text.clone())
        .tooltip({
            let text = text.clone();
            move |window, cx| component::tooltip::Tooltip::new(text.clone()).build(window, cx)
        })
        .child(text)
}

fn feedback(id: &'static str, text: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id)
        .aria_label(text.clone())
        .text_size(px(theme::TEXT_SM))
        .text_color(color)
        .child(text)
        .gpui_test_observe()
}
