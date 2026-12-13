//! Driver-side media import orchestration: an import request becomes a scan
//! job off the service thread — launched immediately when the single-slot
//! scan lane has a free slot, otherwise queued in arrival order and retried
//! once per tick. The shared progress and the queue are folded into the
//! snapshot input, and a finished scan lands as one reversible `AddTracks`
//! edit plus a one-shot summary. Recursion and probing may take seconds, so
//! nothing here ever runs on the service thread itself.

use std::panic::AssertUnwindSafe;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::*;

/// Requests tolerated in the pending queue while the scan lane is busy; a
/// request that would overflow the queue is refused with
/// `MEDIA_IMPORT_UNAVAILABLE` instead of displacing a queued one.
const MAX_PENDING_MEDIA_IMPORTS: usize = 32;

/// What one launch attempt decided. `LaneBusy` asks the caller to keep the
/// request queued (front for a poll retry, back for a fresh request); every
/// other outcome has been fully handled inside.
enum Launch {
    Started,
    LaneBusy,
    Settled,
}

impl ManagedDriver {
    /// Queue an import of `paths` (files and directories mixed) into `node`'s
    /// active playlist. At most one import runs at a time: the scan rides the
    /// pool's single-slot scan lane (`JobPriority::PluginScan`, the repo's
    /// only scan lane). A request that arrives while an import is in flight
    /// or the lane is otherwise busy joins the pending queue in arrival order
    /// and is retried once per tick — a busy lane is never a refusal. The
    /// newest *started* scan wins: each launch bumps the token, so a
    /// completion from a superseded scan is dropped instead of applied.
    pub(super) fn queue_media_import(
        &mut self,
        c: &mut ServiceContext,
        pool: &mut JobPool,
        node: NodeId,
        paths: Vec<PathBuf>,
    ) {
        // Only a media node has a playlist to land in, and an empty selection
        // has nothing to scan; both are silent no-ops. The target list is
        // resolved when the import actually starts, because the node may be
        // gone by the time the queue reaches it (`start_import` re-checks).
        let media_node = c
            .graph
            .snapshot_ref()
            .node(node)
            .is_some_and(|entry| entry.media.is_some());
        if !media_node || paths.is_empty() {
            return;
        }
        // An in-flight import or a busy scan lane parks the request; a
        // startable lane launches it right away.
        let parked = self.media_imports.active.is_some()
            || matches!(self.start_import(c, pool, node, &paths), Launch::LaneBusy);
        if parked {
            self.enqueue_media_import(c, node, paths);
        }
        self.refresh_media_import_entries(c);
    }

    /// Join the pending queue at the back (arrival order), refusing the
    /// request when the queue is full; the refusal never displaces an
    /// already queued import.
    fn enqueue_media_import(&mut self, c: &mut ServiceContext, node: NodeId, paths: Vec<PathBuf>) {
        if self.media_imports.pending.len() >= MAX_PENDING_MEDIA_IMPORTS {
            refuse_media_import(c, node, "too many queued imports");
            return;
        }
        self.media_imports.pending.push_back((node, paths));
    }

    /// Launch one import: resolve the target list now (the node's active
    /// list), reserve a completion slot, and submit the scan job to the
    /// single-slot scan lane. A busy lane reports [`Launch::LaneBusy`] — the
    /// dropped job takes the permit with it, which refunds the completion
    /// slot, and the caller keeps the request queued for the next tick.
    fn start_import(
        &mut self,
        c: &mut ServiceContext,
        pool: &mut JobPool,
        node: NodeId,
        paths: &[PathBuf],
    ) -> Launch {
        // The user may have removed the node (or its playlist state) while
        // the request sat in the queue; such a request fizzles silently.
        let playlist = match c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|entry| entry.media.as_ref())
        {
            Some(media) if !paths.is_empty() => media.active,
            _ => return Launch::Settled,
        };
        let Some(token) = self.media_imports.next_token.checked_add(1) else {
            refuse_media_import(c, node, "import token exhausted");
            return Launch::Settled;
        };
        self.media_imports.next_token = token;
        // Completion storage is reserved before dispatch so a finished scan
        // can always hand its result back; a refused submit drops the permit,
        // which refunds the slot on its own.
        let Ok(permit) = self.queue().port().try_reserve() else {
            refuse_media_import(c, node, "no completion storage left");
            return Launch::Settled;
        };
        let progress = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let worker_progress = Arc::clone(&progress);
        let worker_paths = paths.to_vec();
        let job: Job = Box::new(move || {
            // A panicking scan still reports an (empty) completion, so the
            // in-flight entry cannot stick around forever.
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                scan_paths(
                    &worker_paths,
                    ScanLimits::default(),
                    |path| {
                        let verdict = classify(path);
                        worker_progress.0.fetch_add(1, Ordering::Relaxed);
                        if matches!(verdict, ProbeResult::Ok { .. }) {
                            worker_progress.1.fetch_add(1, Ordering::Relaxed);
                        }
                        verdict
                    },
                    |path, title, duration_secs| Track {
                        path,
                        title,
                        duration_secs,
                    },
                )
            }))
            .unwrap_or_else(|_| {
                log::warn!(target: "moiren::media", "media import scan panicked");
                ScanOutcome::default()
            });
            permit.send_or_dispose(
                Completion::MediaImport {
                    token,
                    node,
                    playlist,
                    outcome,
                },
                drop,
            );
        });
        if let Err(error) = pool.try_submit(JobPriority::PluginScan, job) {
            // A busy lane is not a failure: the caller parks the request and
            // retries next tick. Anything else means this service can never
            // run the import (disconnected pool).
            if matches!(error, DispatchError::Busy) {
                log::debug!(target: "moiren::media", "media import waiting for the busy scan lane");
                return Launch::LaneBusy;
            }
            refuse_media_import(c, node, &format!("scan lane refused the job: {error:?}"));
            return Launch::Settled;
        }
        // Last writer wins: overwrite the tracked entry; the superseded
        // scan's completion (if any) is dropped later by token mismatch.
        self.media_imports.active = Some(ActiveMediaImport {
            token,
            node,
            playlist,
            progress,
        });
        Launch::Started
    }

    /// Try to start the oldest queued import, then fold the shared progress
    /// and the queue into the published snapshot input. A busy scan lane
    /// keeps the request at the head of the queue and retries next tick —
    /// the cost of one failed channel send. Exiting never starts new work.
    pub(super) fn poll_media_imports(&mut self, c: &mut ServiceContext, pool: &mut JobPool) {
        if !self.exiting
            && self.media_imports.active.is_none()
            && let Some((node, paths)) = self.media_imports.pending.pop_front()
            && matches!(self.start_import(c, pool, node, &paths), Launch::LaneBusy)
        {
            // The retried request keeps its place at the head.
            self.media_imports.pending.push_front((node, paths));
        }
        self.refresh_media_import_entries(c);
    }

    /// Rebuild the published import list: the in-flight entry (with live
    /// progress) first, then the queued requests (`scanned: 0, found: 0`).
    /// Only a real movement writes, so idle ticks never touch the publish
    /// gate.
    fn refresh_media_import_entries(&self, c: &mut ServiceContext) {
        let mut entries = Vec::with_capacity(self.media_imports.pending.len() + 1);
        if let Some(active) = self.media_imports.active.as_ref() {
            entries.push(MediaImport {
                node: active.node,
                playlist: active.playlist,
                scanned: active.progress.0.load(Ordering::Relaxed),
                found: active.progress.1.load(Ordering::Relaxed),
            });
        }
        for (node, _) in &self.media_imports.pending {
            entries.push(MediaImport {
                node: *node,
                // Display estimate: the list the import would land in right
                // now; the real target is resolved again at start.
                playlist: c
                    .graph
                    .snapshot_ref()
                    .node(*node)
                    .and_then(|entry| entry.media.as_ref())
                    .map_or(0, |media| media.active),
                scanned: 0,
                found: 0,
            });
        }
        if c.media_imports != entries {
            c.media_imports = entries;
        }
    }

    /// Apply a finished scan: one reversible `AddTracks` edit against the
    /// target list, then the one-shot summary with the measured numbers.
    pub(super) fn complete_media_import(
        &mut self,
        c: &mut ServiceContext,
        token: u64,
        node: NodeId,
        playlist: usize,
        outcome: ScanOutcome<Track>,
    ) {
        // A superseded scan owns no edit, no summary, and no progress entry.
        if self
            .media_imports
            .active
            .as_ref()
            .is_none_or(|active| active.token != token)
        {
            return;
        }
        self.media_imports.active = None;
        // Queued requests stay visible after a completion; the next poll
        // starts the oldest one.
        self.refresh_media_import_entries(c);
        // The user may have removed or switched the target list mid-scan:
        // resolve it now, falling back to the node's current active list.
        let resolved = c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .map(|media| {
                if playlist < media.playlists.len() {
                    playlist
                } else {
                    media.active
                }
            });
        let (added, duplicates, overflow) = match resolved {
            Some(list) => {
                let (kept, duplicates, overflow) = {
                    let snapshot = c.graph.snapshot_ref();
                    let existing = snapshot
                        .node(node)
                        .and_then(|entry| entry.media.as_ref())
                        .and_then(|media| media.playlists.get(list))
                        .map(|target| target.tracks.as_slice())
                        .unwrap_or(&[]);
                    dedupe_and_cap(existing, outcome.tracks)
                };
                let added = kept.len();
                // `dedupe_and_cap` already dropped in-list duplicates and
                // capped to the list capacity, so the edit's own re-checks
                // pass by construction; a failure records its graph fault
                // itself.
                if added > 0 {
                    let _ = c.graph.edit(GraphEdit::EditMedia {
                        node,
                        edit: MediaEdit::AddTracks {
                            playlist: list,
                            tracks: kept,
                            at: None,
                        },
                    });
                }
                (added, duplicates, overflow)
            }
            // The node (or its media state) is gone: nothing lands, but the
            // scan's skip counts stay truthful.
            None => (0, 0, 0),
        };
        c.media_import_summary = Some(MediaImportSummary {
            node,
            added,
            duplicates,
            overflow,
            skipped_unsupported: outcome.skipped_unsupported,
            skipped_unreadable: outcome.skipped_unreadable,
            cause: (outcome.skipped_unreadable > 0)
                .then_some(fault_causes::MEDIA_IMPORT_UNREADABLE),
        });
    }
}

/// Record an import that never started: one-shot summary with the catalog
/// cause, plus the concrete reason in the service log.
fn refuse_media_import(c: &mut ServiceContext, node: NodeId, reason: &str) {
    log::warn!(target: "moiren::media", "media import not started: {reason}");
    c.media_import_summary = Some(MediaImportSummary {
        node,
        added: 0,
        duplicates: 0,
        overflow: 0,
        skipped_unsupported: 0,
        skipped_unreadable: 0,
        cause: Some(fault_causes::MEDIA_IMPORT_UNAVAILABLE),
    });
}

#[cfg(test)]
#[path = "imports_tests.rs"]
mod tests;
