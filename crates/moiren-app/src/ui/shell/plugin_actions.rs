use std::path::PathBuf;

use super::*;
use crate::service::{PluginImportKind, PluginScanPhase, RequestId};

#[derive(Default)]
pub(super) struct PluginActions {
    config_request: Option<RequestId>,
    scan_request: Option<RequestId>,
    import_dialog_open: bool,
}

impl StudioShell {
    pub(crate) fn plugin_config_edit_pending(&self, cx: &App) -> bool {
        self.plugin_actions
            .config_request
            .is_some_and(|id| self.state.read(cx).snapshot.consumed_request_id < id)
    }

    pub(crate) fn plugin_scan_action_pending(&self, cx: &App) -> bool {
        self.plugin_actions
            .scan_request
            .is_some_and(|id| self.state.read(cx).snapshot.consumed_request_id < id)
    }

    pub(crate) fn plugin_import_pending(&self, cx: &App) -> bool {
        self.plugin_actions.import_dialog_open
            || self.plugin_config_edit_pending(cx)
            || self.plugin_scan_action_pending(cx)
    }

    pub(crate) fn open_plugin_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.editor.section = settings::Section::Plugins;
        self.settings.menu = None;
        self.settings
            .plugins
            .page_scroll
            .set_offset(point(px(0.), px(0.)));
        if self.presentation.workspace.is_settings() {
            cx.notify();
        } else {
            self.open_settings(window, cx);
        }
    }

    pub(crate) fn request_plugin_action(&mut self, request: AppRequest, cx: &mut Context<Self>) {
        let phase = self.state.read(cx).snapshot.plugin_scan.phase;
        let config = matches!(request, AppRequest::SetPluginScanConfig(_));
        let allowed = match &request {
            AppRequest::SetPluginScanConfig(_)
            | AppRequest::ScanPlugins { .. }
            | AppRequest::ImportPluginPaths { .. }
            | AppRequest::RetryPluginModule { .. } => {
                phase == PluginScanPhase::Idle && !self.plugin_import_pending(cx)
            }
            AppRequest::CancelPluginScan => {
                matches!(
                    phase,
                    PluginScanPhase::Discovering | PluginScanPhase::Scanning
                ) && !self.plugin_scan_action_pending(cx)
            }
            _ => unreachable!("plugin action must be a plugin request"),
        };
        if !allowed {
            return;
        }
        // Plugin requests have their own UI feedback. The graph and audio
        // controls keep their pending request and last dispatch error.
        match self.state.read(cx).handle.try_request_tracked(request) {
            Ok(id) => {
                if config {
                    self.plugin_actions.config_request = Some(id);
                } else {
                    self.plugin_actions.scan_request = Some(id);
                }
                self.settings.plugins.dispatch_error = None;
            }
            Err(error) => self.settings.plugins.dispatch_error = Some(error),
        }
        cx.notify();
    }

    pub(crate) fn import_plugin_paths(
        &mut self,
        kind: PluginImportKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.plugin_import_pending(cx)
            || self.state.read(cx).snapshot.plugin_scan.phase != PluginScanPhase::Idle
        {
            return;
        }
        self.plugin_actions.import_dialog_open = true;
        let prompt = cx.prompt_for_paths(import_options(kind));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = project::dialog_outcome(prompt.await);
            let _ = this.update(cx, |shell, cx| shell.finish_plugin_dialog(kind, result, cx));
        })
        .detach();
    }

    fn finish_plugin_dialog(
        &mut self,
        kind: PluginImportKind,
        result: Result<Option<Vec<PathBuf>>, String>,
        cx: &mut Context<Self>,
    ) {
        self.plugin_actions.import_dialog_open = false;
        match result {
            Ok(Some(paths)) if !paths.is_empty() => {
                self.settings.plugins.dialog_error = None;
                self.request_plugin_action(AppRequest::ImportPluginPaths { kind, paths }, cx);
            }
            Err(error) => self.settings.plugins.dialog_error = Some(error),
            Ok(_) => {}
        }
        cx.notify();
    }
}

fn import_options(kind: PluginImportKind) -> PathPromptOptions {
    let prompt = match kind {
        PluginImportKind::File => t!("Import plugin files…"),
        PluginImportKind::Vst3Bundle => t!("Import VST3 bundles…"),
        PluginImportKind::Directory => t!("Add plugin folders…"),
    };
    PathPromptOptions {
        files: kind == PluginImportKind::File,
        directories: kind != PluginImportKind::File,
        multiple: true,
        prompt: Some(prompt.into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plugin_import_prompts_use_separate_file_and_directory_modes() {
        use super::{PluginImportKind, import_options};
        for (kind, files) in [
            (PluginImportKind::File, true),
            (PluginImportKind::Vst3Bundle, false),
            (PluginImportKind::Directory, false),
        ] {
            let options = import_options(kind);
            assert_eq!(options.files, files);
            assert_eq!(options.directories, !files);
            assert!(options.multiple);
        }
    }

    #[cfg(feature = "gpui-test")]
    #[gpui_kit::test]
    fn cancelled_and_failed_plugin_dialogs_do_not_dispatch(cx: &mut gpui_kit::TestAppContext) {
        use super::{PluginImportKind, finish_service};

        let (view, cx, runtime) = crate::ui::test_shell(cx);
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                shell.open_plugin_settings(window, cx);
                shell.plugin_actions.import_dialog_open = true;
                shell.finish_plugin_dialog(PluginImportKind::File, Ok(None), cx);
                assert!(!shell.plugin_import_pending(cx));
                assert!(shell.settings.plugins.dialog_error.is_none());
                shell.finish_plugin_dialog(
                    PluginImportKind::Directory,
                    Err("picker unavailable".into()),
                    cx,
                );
                assert_eq!(
                    shell.settings.plugins.dialog_error.as_deref(),
                    Some("picker unavailable")
                );
                assert!(shell.state.read(cx).dispatch_error.is_none());
                assert!(!shell.state.read(cx).pending_request);
            });
        });
        finish_service(runtime);
    }
}
