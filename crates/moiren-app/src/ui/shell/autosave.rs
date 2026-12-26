//! Recovery autosave: the working document is rewritten to a user-owned
//! autosave file once edits settle, and restored on the next launch. Manual
//! "Save project" keeps writing the external file the user chose; explicit
//! persistence empties the slot so it can never hold another session's
//! state.

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use super::*;

/// How long the working document must stay unchanged before the autosave
/// file is rewritten; continuing edits keep extending the wait.
pub(super) const AUTOSAVE_DEBOUNCE: Duration = Duration::from_secs(1);

/// Everything the saved document captures, fingerprinted so the poll can
/// tell "the document would change" from meter churn that never reaches disk.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct AutosaveStamp {
    revision: u64,
    plugin_state_generation: u64,
    library_width_bits: u32,
    processing: moiren_engine::audio_config::ProcessingSettings,
    camera: (f32, f32, f32),
    workspace: crate::project::WorkspaceDocument,
    mixer_order: Vec<moiren_core::graph::NodeId>,
    node_positions: BTreeMap<moiren_core::graph::NodeId, (f32, f32)>,
    name: String,
}

/// Recovery state follows the working document across window lifetimes.
#[derive(Default)]
pub(crate) struct Autosave {
    pub(crate) path: Option<std::path::PathBuf>,
    pub(crate) corrupt_path: Option<std::path::PathBuf>,
    pub(crate) stamp: AutosaveStamp,
    observed: Option<AutosaveStamp>,
    deadline: Option<Instant>,
    write: Option<PendingWrite>,
}

struct PendingWrite {
    completion: Arc<Mutex<AutosaveWriteCompletion>>,
    /// A clear has no stamp: the explicit save already owns the baseline.
    stamp: Option<AutosaveStamp>,
}

impl AutosaveStamp {
    pub(super) fn capture(shell: &StudioShell, cx: &App) -> Self {
        let state = shell.state.read(cx);
        Self {
            revision: state.snapshot.graph.candidate_revision,
            plugin_state_generation: state.snapshot.graph.plugin_state_generation,
            library_width_bits: shell.library.width.to_bits(),
            processing: state.snapshot.audio_settings.processing,
            camera: (
                shell.graph_view.camera.pan_x,
                shell.graph_view.camera.pan_y,
                shell.graph_view.camera.zoom,
            ),
            workspace: StudioShell::workspace_document(shell.presentation.page()),
            mixer_order: shell.mixer.presentation.order.clone(),
            node_positions: shell
                .graph_view
                .node_positions
                .iter()
                .map(|(id, position)| (*id, *position))
                .collect(),
            name: shell.project_io.name.clone(),
        }
    }
}

/// Serialized hand-off between background writes and their UI-thread
/// completion watcher, so writes chain and shutdown can await the newest.
/// Each completion may be awaited by several tasks at once (the UI watcher
/// and the next chained link), so every waiter is woken and the result is
/// handed to all of them.
#[derive(Default)]
struct AutosaveWriteCompletion {
    result: Option<Result<(), String>>,
    waiters: Vec<Waker>,
}

async fn await_completion(completion: Arc<Mutex<AutosaveWriteCompletion>>) -> Result<(), String> {
    poll_fn(move |cx| {
        let mut completion = completion.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(result) = &completion.result {
            Poll::Ready(result.clone())
        } else {
            completion.waiters.push(cx.waker().clone());
            Poll::Pending
        }
    })
    .await
}

/// Publishes a finished result and wakes everyone parked on it.
fn complete(
    publish: &Mutex<AutosaveWriteCompletion>,
    result: Result<(), String>,
) -> impl Iterator<Item = Waker> + '_ {
    let mut completion = publish.lock().unwrap_or_else(|p| p.into_inner());
    completion.result = Some(result);
    std::mem::take(&mut completion.waiters).into_iter()
}

/// Best-effort removal of the recovery slot; a missing file is the goal
/// state, anything else is reported like a failed autosave write.
fn discard_slot_file(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(target: "moiren::app", "clearing autosave: {error}"),
    }
}

impl AutosaveStamp {
    fn matches(&self, shell: &StudioShell, cx: &App) -> bool {
        let state = shell.state.read(cx);
        self.revision == state.snapshot.graph.candidate_revision
            && self.plugin_state_generation == state.snapshot.graph.plugin_state_generation
            && self.library_width_bits == shell.library.width.to_bits()
            && self.processing == state.snapshot.audio_settings.processing
            && self.camera
                == (
                    shell.graph_view.camera.pan_x,
                    shell.graph_view.camera.pan_y,
                    shell.graph_view.camera.zoom,
                )
            && self.workspace == StudioShell::workspace_document(shell.presentation.page())
            && self.mixer_order == shell.mixer.presentation.order
            && shell.graph_view.node_positions.len() == self.node_positions.len()
            && shell
                .graph_view
                .node_positions
                .iter()
                .all(|(id, position)| self.node_positions.get(id) == Some(position))
            && self.name == shell.project_io.name
    }
}

impl Autosave {
    pub(super) fn with_recovery(
        path: Option<std::path::PathBuf>,
        corrupt_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            path,
            corrupt_path,
            ..Self::default()
        }
    }

    fn enqueue(
        &mut self,
        cx: &App,
        stamp: Option<AutosaveStamp>,
        operation: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        let previous = self.write.take();
        let completion = Arc::new(Mutex::new(AutosaveWriteCompletion::default()));
        let publish = completion.clone();
        cx.background_executor()
            .spawn(async move {
                if let Some(previous) = previous {
                    let _ = await_completion(previous.completion).await;
                }
                let result = operation();
                if let Err(error) = &result {
                    log::warn!(target: "moiren::app", "autosave: {error}");
                }
                for waiter in complete(&publish, result) {
                    waiter.wake();
                }
            })
            .detach();
        self.write = Some(PendingWrite { completion, stamp });
    }

    fn settle(&mut self) -> Result<bool, String> {
        let Some(write) = &self.write else {
            return Ok(false);
        };
        let result = write
            .completion
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .result
            .clone();
        let Some(result) = result else {
            return Ok(false);
        };
        let write = self.write.take().expect("completed autosave");
        result?;
        if let Some(stamp) = write.stamp {
            self.stamp = stamp;
        }
        Ok(true)
    }

    pub(super) fn wait(&self, cx: &App) -> Option<Task<()>> {
        let completion = self.write.as_ref()?.completion.clone();
        Some(cx.background_executor().spawn(async move {
            let _ = await_completion(completion).await;
        }))
    }
}

impl StudioShell {
    pub(super) fn poll_autosave(&mut self, cx: &mut Context<Self>) {
        self.poll_autosave_at(Instant::now(), cx);
    }

    /// The desktop pump runs even when frames are paused. Only a new
    /// document stamp moves the deadline; meter updates and idle polls
    /// leave it in place.
    pub(super) fn poll_autosave_at(&mut self, now: Instant, cx: &mut Context<Self>) {
        if self.autosave.path.is_none() {
            return;
        }
        match self.autosave.settle() {
            Ok(true) => {
                if matches!(
                    self.project_io.message,
                    Some(project::ProjectMessage::AutoSaveFailed { .. })
                ) {
                    self.project_io.message = None;
                    cx.notify();
                }
            }
            Ok(false) => {}
            Err(error) => {
                self.project_io.message =
                    Some(project::ProjectMessage::AutoSaveFailed { cause: error });
                cx.notify();
                self.autosave
                    .deadline
                    .get_or_insert(now + AUTOSAVE_DEBOUNCE);
            }
        }
        let observed = self
            .autosave
            .observed
            .as_ref()
            .unwrap_or(&self.autosave.stamp);
        if !observed.matches(self, cx) {
            self.autosave.observed = Some(AutosaveStamp::capture(self, cx));
            self.autosave.deadline = Some(now + AUTOSAVE_DEBOUNCE);
        }
        if self.autosave.write.is_none()
            && self
                .autosave
                .deadline
                .is_some_and(|deadline| now >= deadline)
        {
            self.autosave.deadline = None;
            if !self.autosave.stamp.matches(self, cx)
                && let Err(error) = self.autosave_write_now(cx)
            {
                // Same channel as a failed background write, so the status
                // bar's visible autosave failure covers both the serialization
                // failure here and the disk failure settled above.
                self.project_io.message = Some(project::ProjectMessage::AutoSaveFailed {
                    cause: error.to_string(),
                });
                self.autosave.deadline = Some(now + AUTOSAVE_DEBOUNCE);
                cx.notify();
            }
        }
    }

    pub(super) fn autosave_write_now(
        &mut self,
        cx: &App,
    ) -> Result<(), crate::project::PersistenceError> {
        let Some(path) = self.autosave.path.clone() else {
            return Ok(());
        };
        let document = self.project_document(cx)?;
        let stamp = AutosaveStamp::capture(self, cx);
        self.autosave.enqueue(cx, Some(stamp), move || {
            crate::project::save_autosave_at(&path, &document).map_err(|error| error.to_string())
        });
        Ok(())
    }

    /// Explicit persistence empties the recovery slot. Repeat the removal
    /// behind any in-flight write, which could otherwise resurrect the slot.
    pub(super) fn autosave_clear(&mut self, cx: &App) {
        self.autosave.observed = None;
        self.autosave.deadline = None;
        let Some(path) = self.autosave.path.clone() else {
            return;
        };
        discard_slot_file(&path);
        self.autosave.enqueue(cx, None, move || {
            discard_slot_file(&path);
            Ok(())
        });
    }

    /// Publish the newest document before releasing the window or quitting.
    /// A queued write is itself the baseline here: even a return to the
    /// previously saved layout may need to supersede a write in flight.
    pub(super) fn queue_autosave_flush(&mut self, cx: &App) {
        self.autosave.deadline = None;
        // A failed write leaves the saved baseline intact, so an unsaved
        // document is retried here as well as by the ordinary debounce.
        let _ = self.autosave.settle();
        let baseline = self
            .autosave
            .write
            .as_ref()
            .and_then(|write| write.stamp.as_ref())
            .unwrap_or(&self.autosave.stamp);
        if !baseline.matches(self, cx)
            && let Err(error) = self.autosave_write_now(cx)
        {
            log::warn!(target: "moiren::app", "autosave: {error}");
        }
    }

    /// Quarantines a corrupt startup autosave file under a timestamped copy
    /// and re-enables session autosave on the freed slot.
    pub(super) fn quarantine_corrupt_autosave(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.autosave.corrupt_path.take() else {
            return;
        };
        match crate::project::quarantine_corrupt_file(&slot) {
            Ok(_) => {
                self.autosave.path = Some(slot);
                self.autosave.stamp = AutosaveStamp::capture(self, cx);
                self.autosave.observed = None;
                self.autosave.deadline = None;
            }
            Err(error) => {
                log::warn!(target: "moiren::app", "quarantining corrupt autosave: {error}");
                self.autosave.corrupt_path = Some(slot);
                self.project_io.message = Some(project::ProjectMessage::AutoSaveFailed {
                    cause: error.to_string(),
                });
            }
        }
    }

    pub(super) fn autosave_flush(&mut self, cx: &App) -> Option<Task<()>> {
        self.queue_autosave_flush(cx);
        self.autosave.wait(cx)
    }
}
