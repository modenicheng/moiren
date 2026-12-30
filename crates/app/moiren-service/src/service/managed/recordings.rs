//! Recording orchestration: engine leases and worker sessions live here, the
//! context-side domain mirrors them for snapshots. After the service opens
//! the sink, writes and finalization belong to the recording worker.
use super::*;
use crate::service::recording::{
    DiskProbe, RecordingPhase, RecordingRate, local_date_time, recording_file_path,
};

use moiren_core::graph::NodeKind;
use moiren_recorder::{ManagedRecording, RecordingSession, RecordingState};

/// One live recording: the worker session plus the cleanup slot reserved for
/// its eventual drop, mirroring how the lifecycle owner reserves before it
/// opens a host, so disposal never needs additional storage.
pub(super) struct OwnedRecording {
    pub(super) session: RecordingSession,
    cleanup: DeferredPermit,
    sample_rate: u32,
    space: DiskProbe,
    rate: Option<RecordingRate>,
    /// Set while the session parks between engine owners; the rebind poll
    /// clears it once the replacement owner's reader is attached.
    rebinding: bool,
    /// The last accepted user pause intent, restored after a rebind.
    user_paused: bool,
}

impl ManagedDriver {
    pub(super) fn start_recording(
        &mut self,
        c: &mut ServiceContext,
        node: NodeId,
        directory: std::path::PathBuf,
        format: crate::service::RecordingFormat,
        mp3: moiren_recorder::Mp3Encoding,
        flac: moiren_recorder::FlacEncoding,
    ) {
        if c.recordings
            .phase(node)
            .is_some_and(|phase| !phase.is_terminal())
        {
            // Double start; the UI hides active controls, and a second lease
            // would fail anyway. Keep the first file running.
            return;
        }
        let Some(owner) = self.owner.as_ref() else {
            c.recordings
                .fail_start(node, "audio engine is not running".into());
            return;
        };
        if c.core.phase() != SessionPhase::Running {
            c.recordings
                .fail_start(node, "start audio before recording".into());
            return;
        }
        if c.graph.snapshot_ref().kind_of(node) != Some(NodeKind::Recorder) {
            c.recordings
                .fail_start(node, "node is not a recorder".into());
            return;
        }
        let Ok(cleanup) = c.try_reserve_cleanup() else {
            c.recordings
                .fail_start(node, "too many pending cleanups".into());
            return;
        };
        if let Err(error) = std::fs::create_dir_all(&directory) {
            c.recordings
                .fail_start(node, format!("cannot create recording directory: {error}"));
            return;
        }
        // The managed entry point claims the lease, creates the sink first
        // (format errors return the reader without changing capture),
        // discards the preroll queued since graph start, then spawns a
        // rebindable worker that survives later owner swaps. The discard
        // waits out any in-flight observer block, which can park this thread
        // for up to one audio block: a user-initiated one-off on the service
        // loop, never a per-poll cost.
        let sample_rate = owner.audio_settings.processing.sample_rate;
        let reader = match owner.observer.recorder_reader(node) {
            Ok(reader) => reader,
            Err(error) => {
                c.recordings.fail_start(node, error.to_string());
                return;
            }
        };
        let path = recording_file_path(&directory, local_date_time(), format, |p| p.exists());
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut channels = 0;
        let started = reader.record_rebindable_now(|count| {
            channels = count;
            match format {
                crate::service::RecordingFormat::Wav => Ok(Box::new(
                    moiren_recorder::WavRecording::create(&path, channels, sample_rate)?,
                )
                    as Box<dyn moiren_recorder::RecordingSink>),
                crate::service::RecordingFormat::Mp3 => Ok(Box::new(
                    moiren_recorder::Mp3Recording::create(&path, channels, sample_rate, mp3)?,
                )),
                crate::service::RecordingFormat::Flac => Ok(Box::new(
                    moiren_recorder::FlacRecording::create(&path, channels, sample_rate, flac)?,
                )),
            }
        });
        match started {
            Ok(session) => {
                c.recordings
                    .begin(node, file_name, path.clone(), sample_rate);
                self.recording_sessions.insert(
                    node,
                    OwnedRecording {
                        session,
                        cleanup,
                        sample_rate,
                        space: DiskProbe::new(directory),
                        rate: RecordingRate::new(format, mp3, sample_rate, channels),
                        rebinding: false,
                        user_paused: false,
                    },
                );
                log::info!(
                    target: "moiren::audio::service",
                    "recording started: node={node:?} path={}",
                    path.display(),
                );
            }
            Err(error) => {
                c.recordings
                    .fail_start(node, format!("cannot open recording file: {error}"));
            }
        }
    }

    pub(super) fn pause_recording(&mut self, c: &mut ServiceContext, node: NodeId) {
        if c.recordings.phase(node) == Some(RecordingPhase::Recording)
            && let Some(recording) = self.recording_sessions.get_mut(&node)
        {
            recording.user_paused = true;
            recording.session.pause();
        }
    }

    pub(super) fn resume_recording(&mut self, c: &mut ServiceContext, node: NodeId) {
        if c.recordings.phase(node) == Some(RecordingPhase::Paused)
            && let Some(recording) = self.recording_sessions.get_mut(&node)
        {
            recording.user_paused = false;
            recording.session.resume();
        }
    }

    pub(super) fn stop_recording(&mut self, c: &mut ServiceContext, node: NodeId) {
        if matches!(
            c.recordings.phase(node),
            Some(RecordingPhase::Recording | RecordingPhase::Paused | RecordingPhase::Rebinding)
        ) && let Some(recording) = self.recording_sessions.get_mut(&node)
        {
            recording.rebinding = false;
            recording.session.close_rebind();
            recording.session.stop();
            c.recordings.set_stopping(node);
        }
    }

    /// Fold worker statuses into the domain and retire terminal sessions.
    /// Runs every poll; `status()` is a mutex-guarded clone of a small
    /// struct, and there is one session per recorder node at most.
    pub(super) fn poll_recordings(&mut self, c: &mut ServiceContext) {
        if !self.exiting {
            c.recordings.poll_preview();
        }
        // A recorder node removed from the graph (or changed into another
        // kind) has no Stop button left in the UI; finalize and retire its
        // session instead of leaving the file open until exit or restart.
        let orphaned: Vec<NodeId> = self
            .recording_sessions
            .keys()
            .copied()
            .filter(|node| c.graph.snapshot_ref().kind_of(*node) != Some(NodeKind::Recorder))
            .collect();
        for node in orphaned {
            if let Some(recording) = self.recording_sessions.remove(&node) {
                recording.session.close_rebind();
                recording.session.stop();
                self.dispose_recording(c, recording);
            }
        }
        c.recordings
            .retain_nodes(|node| c.graph.snapshot_ref().kind_of(node) == Some(NodeKind::Recorder));
        let mut terminal = Vec::new();
        for (node, recording) in &mut self.recording_sessions {
            let status = recording.session.status();
            c.recordings.observe(*node, &status);
            if matches!(
                status.state,
                RecordingState::Finished | RecordingState::Failed
            ) {
                terminal.push(*node);
            } else if c.recordings.phase(*node) != Some(RecordingPhase::Stopping) {
                let remaining = recording.rate.and_then(|rate| {
                    let sample = recording
                        .space
                        .poll(&c.recordings.disk_worker, status.written_frames)?;
                    Some(rate.remaining_secs(
                        sample.free_bytes,
                        sample.written_frames,
                        status.written_frames,
                    ))
                });
                c.recordings.set_remaining_secs(*node, remaining);
            }
        }
        for node in terminal {
            if let Some(recording) = self.recording_sessions.remove(&node) {
                self.dispose_recording(c, recording);
            }
        }
    }

    /// Ask the workers to finalize independently of the retiring host.
    pub(super) fn retire_recordings(&mut self, c: &mut ServiceContext) {
        for (node, recording) in &mut self.recording_sessions {
            recording.rebinding = false;
            recording.session.close_rebind();
            recording.session.stop();
            c.recordings.set_stopping(*node);
        }
    }

    /// The owner is being replaced, not torn down: park every live session
    /// on its open file. The rebind poll attaches the replacement owner's
    /// readers as soon as it runs, so the recording continues with at most
    /// a short gap.
    pub(super) fn detach_recordings(&mut self, c: &mut ServiceContext) {
        for (node, recording) in &mut self.recording_sessions {
            let phase = c.recordings.phase(*node);
            if !matches!(
                phase,
                Some(RecordingPhase::Recording | RecordingPhase::Paused)
            ) {
                continue;
            }
            recording.session.pause();
            recording.rebinding = true;
            c.recordings.set_rebinding(*node);
        }
    }

    /// Attach the running owner's readers to parked sessions. A recorder
    /// node that no longer exists in the active graph finalizes its file.
    pub(super) fn poll_recording_rebinds(
        &mut self,
        c: &mut ServiceContext,
        snapshot: &host::ProjectSnapshot,
    ) {
        if snapshot.state.execution != ExecutionState::Running {
            return;
        }
        let rebinding: Vec<NodeId> = self
            .recording_sessions
            .iter()
            .filter(|(_, recording)| recording.rebinding)
            .map(|(node, _)| *node)
            .collect();
        for node in rebinding {
            let Some(owner) = self.owner.as_ref() else {
                return;
            };
            let Some(recording) = self.recording_sessions.get_mut(&node) else {
                continue;
            };
            if owner.audio_settings.processing.sample_rate != recording.sample_rate {
                self.stop_recording(c, node);
                continue;
            }
            let attach = owner
                .observer
                .recorder_reader(node)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::NotConnected, error))
                .and_then(|reader| reader.claim_reader());
            match attach {
                Ok(reader) => {
                    if recording.session.reattach(reader).is_ok() {
                        recording.rebinding = false;
                        if recording.user_paused {
                            // Restore the user's pause verdict, not the
                            // detach gate.
                            c.recordings.set_rebound(node);
                            c.recordings.set_paused(node, true);
                        } else {
                            recording.session.resume();
                            c.recordings.set_rebound(node);
                        }
                        log::info!(
                            target: "moiren::audio::service",
                            "recording reattached: node={node:?}",
                        );
                    } else {
                        // The file's channel count no longer matches the
                        // graph: finalize instead of corrupting the file.
                        self.stop_recording(c, node);
                    }
                }
                Err(error) => {
                    if error.kind() == std::io::ErrorKind::WouldBlock {
                        // The reader exists but is momentarily claimed;
                        // retry on a later poll.
                        continue;
                    }
                    // At Running, a missing reader means the node is not a
                    // recorder in the active graph anymore.
                    self.stop_recording(c, node);
                }
            }
        }
    }

    /// Dropping a session joins its worker, so it belongs on the cleanup
    /// lane. The reserved permit guarantees admission; a terminal session's
    /// join is immediate (its worker already exited).
    pub(super) fn dispose_recording(&mut self, c: &mut ServiceContext, recording: OwnedRecording) {
        let OwnedRecording {
            session, cleanup, ..
        } = recording;
        let job: Job = Box::new(move || drop(session));
        if c.defer_reserved_cleanup(cleanup, job).is_err() {
            unreachable!("recording cleanup permit belongs to context");
        }
    }
}
