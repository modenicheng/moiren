//! The media playlist card's interaction surface. This module currently
//! carries only the shared import entry point (`prompt_import`); the card's
//! click dispatch, scroll handling, and pointer gestures are appended here
//! by the later card tasks (F2a), so card and inspector keep one import
//! path instead of growing parallel ones.

use std::path::PathBuf;

use super::*;
use crate::ui::shell::project::dialog_outcome;

/// Opens the system file dialog and dispatches one
/// [`AppRequest::ImportMedia`] for `node` with the chosen paths.
/// `directories == false` picks files, `true` picks a folder; both allow
/// multi-select. Canceling (nothing or empty chosen) dispatches nothing,
/// and the request is safe even if the node has since left the graph (the
/// service ignores unknown nodes).
// Not wired yet: the card click and the inspector button (F2a/F3a) are the
// callers this entry point exists for; drop this allow when they land.
#[allow(dead_code)]
pub(in crate::ui) fn prompt_import(
    shell: &mut StudioShell,
    node: moiren_core::graph::NodeId,
    directories: bool,
    cx: &mut Context<StudioShell>,
) {
    if shell.graph_view.media_import_dialog {
        return;
    }
    shell.graph_view.media_import_dialog = true;
    let prompt = cx.prompt_for_paths(import_options(directories));
    cx.notify();
    cx.spawn(async move |this, cx| {
        let result = dialog_outcome(prompt.await);
        let _ = this.update(cx, |shell, cx| shell.finish_media_import(node, result, cx));
    })
    .detach();
}

fn import_options(directories: bool) -> PathPromptOptions {
    let prompt = if directories {
        t!("Import a folder of audio files")
    } else {
        t!("Import audio files")
    };
    PathPromptOptions {
        files: !directories,
        directories,
        multiple: true,
        prompt: Some(prompt.into()),
    }
}

impl StudioShell {
    fn finish_media_import(
        &mut self,
        node: moiren_core::graph::NodeId,
        result: Result<Option<Vec<PathBuf>>, String>,
        cx: &mut Context<Self>,
    ) {
        self.graph_view.media_import_dialog = false;
        match result {
            Ok(Some(paths)) if !paths.is_empty() => self.state.update(cx, |state, _| {
                state.dispatch(AppRequest::ImportMedia { node, paths })
            }),
            Err(error) => {
                log::warn!(target: "moiren::media", "import dialog failed: {error}")
            }
            Ok(_) => {}
        }
        cx.notify();
    }
}
