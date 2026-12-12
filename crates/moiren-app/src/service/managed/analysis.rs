//! Driver-side console-analysis orchestration: while a media node's console
//! shows a track that has no cached analysis yet, one whole-file analysis
//! (normalized waveform peaks, artist tag, decoded cover) is submitted to the
//! dedicated single-slot analysis lane, and the result lands in the bounded
//! LRU cache on the service context. Nothing queues: the poll re-decides
//! every tick which track is worth analyzing, so a queue could only hold
//! stale work. File decoding runs on the lane's worker, never on the service
//! thread.

use std::panic::AssertUnwindSafe;
use std::path::Path;

use moiren_engine::media::analyze::{analyze_peaks_path, read_tags_path};

use super::*;

impl ManagedDriver {
    /// Every poll, while no analysis is in flight: walk the media nodes in
    /// order and submit an analysis for the first console track that has no
    /// cached result yet. A busy or refusing lane is retried next tick; an
    /// exiting driver never starts new work. At most one submission per tick.
    pub(super) fn poll_media_analysis(&mut self, c: &mut ServiceContext, pool: &mut JobPool) {
        if self.exiting || self.media_analysis.is_some() {
            return;
        }
        // One candidate per tick: the first console track without a cached
        // analysis, in node order.
        let candidate = {
            let snapshot = c.graph.snapshot_ref();
            let cards = c.media_playback.cards(snapshot);
            cards.iter().find_map(|card| {
                let media = snapshot
                    .node(card.node)
                    .and_then(|state| state.media.as_ref())?;
                let path = console_path(media, card.current)?;
                (c.media_analysis.get(path).is_none()).then(|| path.to_path_buf())
            })
        };
        let Some(path) = candidate else {
            return;
        };
        self.start_media_analysis(pool, &path);
    }

    /// Reserve a completion slot and submit one analysis job for `path`.
    /// Nothing starts on a busy lane or exhausted completion storage; the
    /// in-flight marker stays clear and the poll simply retries next tick.
    fn start_media_analysis(&mut self, pool: &mut JobPool, path: &Path) {
        // Completion storage is reserved before dispatch so a finished job
        // can always hand its result back; a refused submit drops the permit,
        // which refunds the slot on its own.
        let Ok(permit) = self.queue().port().try_reserve() else {
            return;
        };
        let worker_path = path.to_path_buf();
        let job: Job = Box::new(move || {
            let job_path = worker_path.clone();
            // A panicking analysis still reports an (empty) completion, so
            // the in-flight marker cannot stick around forever.
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(move || {
                // Peaks and tags fail independently: a file the peak decoder
                // rejects (more channels than the playback pipeline allows,
                // for instance) still shows its artist and cover, and vice
                // versa. Neither failure is an error story — the empty
                // result is cached like any other.
                let peaks = analyze_peaks_path(&job_path, WAVE_COLUMNS).unwrap_or_default();
                let (artist, cover) = match read_tags_path(&job_path) {
                    Ok(tags) => (
                        tags.artist,
                        tags.cover.and_then(|cover| decode_cover(&cover.data)),
                    ),
                    Err(_) => (None, None),
                };
                AnalysisOutcome {
                    path: job_path,
                    artist,
                    peaks,
                    cover,
                }
            }))
            .unwrap_or_else(|_| {
                log::debug!(target: "moiren::media", "media track analysis panicked");
                AnalysisOutcome {
                    path: worker_path,
                    artist: None,
                    peaks: Vec::new(),
                    cover: None,
                }
            });
            permit.send_or_dispose(Completion::MediaAnalysis { outcome }, drop);
        });
        if let Err(error) = pool.try_submit(JobPriority::MediaAnalysis, job) {
            // A busy lane is not a failure; the node order keeps the earliest
            // console track first on the retry. Anything else means this
            // service can never run the analysis (disconnected pool), which
            // only exists while exiting.
            log::debug!(target: "moiren::media", "media analysis not started: {error:?}");
            return;
        }
        self.media_analysis = Some(path.to_path_buf());
    }

    /// A finished analysis: the result goes into the cache whether or not
    /// the path is still a console track (switching back must not
    /// re-analyze), and the in-flight marker clears so the next poll can
    /// pick new work. Empty results are cached too: a file that analyzed to
    /// nothing stays a known nothing instead of being re-decoded every tick.
    pub(super) fn finish_media_analysis(
        &mut self,
        c: &mut ServiceContext,
        outcome: AnalysisOutcome,
    ) {
        self.media_analysis = None;
        c.media_analysis
            .insert(outcome.path, outcome.artist, outcome.peaks, outcome.cover);
    }
}

#[cfg(test)]
#[path = "analysis_tests.rs"]
mod tests;
