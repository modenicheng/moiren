use super::*;
use crate::tests::{observe, settings};
use crate::{PlainRecording, wav::WavRecording};
use moiren_engine::{recorder::recorder, sample::ProcessingSample};
use std::io::{Cursor, Seek, Write};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct Destination {
    bytes: Arc<Mutex<Cursor<Vec<u8>>>>,
    fail_write: Arc<AtomicBool>,
    fail_flush: Arc<AtomicBool>,
}

impl Write for Destination {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fail_write.load(Ordering::Acquire) {
            return Err(io::Error::other("injected recording data failure"));
        }
        self.bytes.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.fail_flush.load(Ordering::Acquire) {
            return Err(io::Error::other("injected recording flush failure"));
        }
        Ok(())
    }
}

impl Seek for Destination {
    fn seek(&mut self, position: std::io::SeekFrom) -> io::Result<u64> {
        self.bytes.lock().unwrap().seek(position)
    }
}

fn wait_for(session: &RecordingSession, predicate: impl Fn(&RecordingStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = session.status();
        if predicate(&status) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out: {status:?}");
        std::thread::yield_now();
    }
}

fn assert_wav(destination: &Destination, expected: &[f32]) {
    let storage = destination.bytes.lock().unwrap();
    let bytes = storage.get_ref();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
        bytes.len() - 8
    );
    assert_eq!(
        u32::from_le_bytes(bytes[46..50].try_into().unwrap()) as usize,
        expected.len()
    );
    assert_eq!(
        u32::from_le_bytes(bytes[54..58].try_into().unwrap()) as usize,
        expected.len() * 4
    );
    let samples: Vec<f32> = bytes[58..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes(*sample))
        .collect();
    assert_eq!(samples, expected);
}

#[test]
fn worker_drains_while_running_and_finish_preserves_queued_tail() {
    let (mut recorder, reader) = recorder(1, settings(16)).unwrap();
    observe::<f32>(&mut recorder, &[&[1.0, 2.0]]);
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    wait_for(&session, |status| status.written_frames == 2);
    observe::<f32>(&mut recorder, &[&[3.0, 4.0]]);
    let summary = session.finish().unwrap();
    assert_eq!(summary.written_frames, 4);
    assert_eq!(summary.stats.accepted_frames, 4);
    assert_eq!(summary.stats.read_frames, 4);
    assert_wav(&destination, &[1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn rebindable_session_continues_one_file_across_reader_swaps() {
    let (mut first, reader) = recorder(1, settings(16)).unwrap();
    let destination = Destination::default();
    let wav = WavRecording::from_writer(destination.clone(), 1, 48_000).unwrap();
    // `RecordingSession::start` is a `_now` entry point: capture observed
    // after the call is what lands in the file.
    let session = RecordingSession::start(reader, wav).unwrap();
    observe::<f32>(&mut first, &[&[1.0, 2.0]]);
    wait_for(&session, |status| status.written_frames == 2);
    // The orchestrator pauses across the swap: paused spans must stay out
    // of the file even though the reader changes underneath.
    session.pause();
    wait_for(&session, |status| status.paused);
    // The owning engine retires: the worker drains the tail and parks
    // instead of finalizing while the rebind slot stays open.
    drop(first);
    std::thread::sleep(Duration::from_millis(50));
    let parked = session.status();
    assert_eq!(parked.state, RecordingState::Recording);
    assert_eq!(parked.written_frames, 2);
    // A mismatched replacement is refused without touching the file.
    let (_, narrow) = recorder(2, settings(16)).unwrap();
    assert_eq!(
        session.reattach(narrow),
        Err(ReattachError::ChannelMismatch {
            expected: 1,
            got: 2
        })
    );
    // The replacement owner's queued preroll is discarded at install; the
    // pause gate propagates onto the fresh reader, so the paused span that
    // follows the swap never reaches the file.
    let (mut second, replacement) = recorder(1, settings(16)).unwrap();
    observe::<f32>(&mut second, &[&[9.0]]);
    session.reattach(replacement).unwrap();
    assert!(session.status().paused, "the gate survives the swap");
    observe::<f32>(&mut second, &[&[9.5]]);
    session.resume();
    wait_for(&session, |status| !status.paused);
    observe::<f32>(&mut second, &[&[3.0, 4.0]]);
    wait_for(&session, |status| status.written_frames == 4);
    let summary = session.finish().unwrap();
    assert_eq!(summary.written_frames, 4);
    assert_wav(&destination, &[1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn closed_rebind_slot_finalizes_without_a_replacement() {
    let (mut first, reader) = recorder(1, settings(8)).unwrap();
    let destination = Destination::default();
    let wav = WavRecording::from_writer(destination.clone(), 1, 48_000).unwrap();
    let session = RecordingSession::start(reader, wav).unwrap();
    observe::<f32>(&mut first, &[&[0.5]]);
    wait_for(&session, |status| status.written_frames == 1);
    drop(first);
    // No replacement will come: the closed slot lets the worker finalize.
    session.close_rebind();
    wait_for(&session, |status| status.state == RecordingState::Finished);
    assert_eq!(session.finish().unwrap().written_frames, 1);
    assert_wav(&destination, &[0.5]);
}

#[test]
fn worker_finalizes_after_source_disconnect_without_explicit_stop() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    observe::<f64>(&mut recorder, &[&[0.25, -0.5]]);
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    drop(recorder);
    wait_for(&session, |status| status.state == RecordingState::Finished);
    assert_eq!(session.finish().unwrap().written_frames, 2);
    assert_wav(&destination, &[0.25, -0.5]);
}

#[test]
fn paused_session_skips_spans_and_resumes_into_the_same_file() {
    let (mut recorder, reader) = recorder(1, settings(16)).unwrap();
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    observe::<f32>(&mut recorder, &[&[1.0, 2.0]]);
    wait_for(&session, |status| status.written_frames == 2);
    session.pause();
    wait_for(&session, |status| status.paused);
    // Paused blocks reach neither the file nor the counters.
    observe::<f32>(&mut recorder, &[&[9.0, 9.5, 9.75]]);
    let paused = session.status();
    assert_eq!(paused.state, RecordingState::Recording);
    assert_eq!(paused.written_frames, 2);
    assert_eq!(paused.stats.accepted_frames, 2);
    assert_eq!(paused.stats.dropped_frames, 0);
    session.resume();
    wait_for(&session, |status| !status.paused);
    observe::<f32>(&mut recorder, &[&[3.0]]);
    wait_for(&session, |status| status.written_frames == 3);
    let summary = session.finish().unwrap();
    assert_eq!(summary.written_frames, 3);
    assert_wav(&destination, &[1.0, 2.0, 3.0]);
}

#[test]
fn worker_latches_data_failure_stops_capture_and_reports_finish_error() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    destination.fail_write.store(true, Ordering::Release);
    observe::<f32>(&mut recorder, &[&[1.0, 2.0]]);
    wait_for(&session, |status| status.state == RecordingState::Failed);
    let status = session.status();
    assert_eq!(status.written_frames, 0);
    assert_eq!(status.stats.state, RecorderState::Stopped);
    assert!(
        status
            .error
            .unwrap()
            .message
            .contains("injected recording data failure")
    );
    assert!(session.finish().is_err());
}

#[test]
fn worker_reports_finalization_failure_and_drop_joins_finalization() {
    let (recorder, reader) = recorder(1, settings(8)).unwrap();
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    destination.fail_flush.store(true, Ordering::Release);
    assert!(
        session
            .finish()
            .unwrap_err()
            .to_string()
            .contains("flush failure")
    );
    drop(recorder);

    // The imported `recorder` factory is shadowed by the dropped local
    // binding, so this second spawn spells out the full path like the
    // engine original did.
    let (mut recorder, reader) = moiren_engine::recorder::recorder(1, settings(8)).unwrap();
    observe::<f32>(&mut recorder, &[&[0.75]]);
    let destination = Destination::default();
    drop(
        reader
            .record_with_writer(destination.clone(), 48_000)
            .unwrap(),
    );
    assert_wav(&destination, &[0.75]);
}

struct RevocableSource {
    reader: RecorderReader,
    active: Arc<AtomicBool>,
    returned: Arc<AtomicBool>,
}

impl RecordingSource for RevocableSource {
    fn reader(&mut self) -> Option<&mut RecorderReader> {
        Some(&mut self.reader)
    }

    fn finished(&mut self) -> bool {
        !self.active.load(Ordering::Acquire) || self.reader.state() != RecorderState::Recording
    }
}

impl Drop for RevocableSource {
    fn drop(&mut self) {
        self.returned.store(true, Ordering::Release);
    }
}

#[test]
fn revoked_source_stops_and_returns_lease_before_terminal_publication() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    observe::<f32>(&mut recorder, &[&[0.5, -0.75]]);
    let active = Arc::new(AtomicBool::new(true));
    let returned = Arc::new(AtomicBool::new(false));
    let destination = Destination::default();
    let wav = WavRecording::from_writer(destination.clone(), 1, 48_000).unwrap();
    let source = RevocableSource {
        reader,
        active: Arc::clone(&active),
        returned: Arc::clone(&returned),
    };
    let session = spawn_recording(source, wav).unwrap();
    active.store(false, Ordering::Release);
    wait_for(&session, |status| status.state == RecordingState::Finished);
    assert!(returned.load(Ordering::Acquire));
    assert_eq!(session.finish().unwrap().written_frames, 2);
    assert_wav(&destination, &[0.5, -0.75]);
}

struct PanickingWriter(Destination);

impl Write for PanickingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.fail_write.load(Ordering::Acquire) {
            panic!("injected destination panic");
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Seek for PanickingWriter {
    fn seek(&mut self, position: std::io::SeekFrom) -> io::Result<u64> {
        self.0.seek(position)
    }
}

#[test]
fn destination_panic_is_observable_and_returns_stopped_source() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    let destination = Destination::default();
    let active = Arc::new(AtomicBool::new(true));
    let returned = Arc::new(AtomicBool::new(false));
    let source = RevocableSource {
        reader,
        active,
        returned: Arc::clone(&returned),
    };
    let wav = WavRecording::from_writer(PanickingWriter(destination.clone()), 1, 48_000).unwrap();
    let session = spawn_recording(source, wav).unwrap();
    destination.fail_write.store(true, Ordering::Release);
    observe::<f32>(&mut recorder, &[&[1.0]]);
    wait_for(&session, |status| status.state == RecordingState::Failed);
    assert!(returned.load(Ordering::Acquire));
    assert_eq!(session.status().stats.state, RecorderState::Stopped);
    assert!(
        session
            .finish()
            .unwrap_err()
            .to_string()
            .contains("panicked")
    );
}

type ConversionGate = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
);
thread_local! {
    static CONVERSION_GATE: std::cell::RefCell<Option<ConversionGate>> = const {
        std::cell::RefCell::new(None)
    };
}

#[derive(Clone, Copy)]
struct GatedSample(f64);

impl ProcessingSample for GatedSample {
    const ZERO: Self = Self(0.0);

    fn from_f64(value: f64) -> Self {
        Self(value)
    }

    fn to_f64(self) -> f64 {
        CONVERSION_GATE.with(|gate| {
            if let Some((entered, release)) = gate.borrow_mut().take() {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
        });
        self.0
    }
}

#[test]
fn stop_waits_for_inflight_publication_before_finalizing_wav_tail() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    let destination = Destination::default();
    let session = reader
        .record_with_writer(destination.clone(), 48_000)
        .unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let observer = std::thread::spawn(move || {
        CONVERSION_GATE.with(|gate| *gate.borrow_mut() = Some((entered_tx, release_rx)));
        observe::<GatedSample>(&mut recorder, &[&[0.25, -0.5]]);
        recorder
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    session.stop();
    wait_for(&session, |status| status.state != RecordingState::Recording);
    let while_inflight = session.status();
    release_tx.send(()).unwrap();
    let recorder = observer.join().unwrap();
    let summary = session.finish().unwrap();
    assert_eq!(while_inflight.state, RecordingState::Stopping);
    assert_eq!(while_inflight.written_frames, 0);
    assert_eq!(summary.written_frames, 2);
    assert_wav(&destination, &[0.25, -0.5]);
    drop(recorder);
}

#[test]
fn unstarted_worker_guard_settles_inflight_capture_before_returning_source() {
    let (mut recorder, reader) = recorder(1, settings(8)).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let observer = std::thread::spawn(move || {
        CONVERSION_GATE.with(|gate| *gate.borrow_mut() = Some((entered_tx, release_rx)));
        observe::<GatedSample>(&mut recorder, &[&[0.25]]);
        recorder
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (returned_tx, returned_rx) = std::sync::mpsc::sync_channel(1);
    let guard_owner = std::thread::spawn(move || {
        // Thread spawn failure drops this guard without ever entering run().
        drop(SourceGuard(Box::new(reader)));
        returned_tx.send(()).unwrap();
    });
    let premature = returned_rx.recv_timeout(Duration::from_millis(100)).is_ok();
    release_tx.send(()).unwrap();
    guard_owner.join().unwrap();
    drop(observer.join().unwrap());
    assert!(
        !premature,
        "unstarted worker returned the source during publication"
    );
}

struct InspectOnFinishSource {
    reader: RecorderReader,
    observed: Arc<Mutex<Option<(RecorderState, bool)>>>,
}

impl RecordingSource for InspectOnFinishSource {
    fn reader(&mut self) -> Option<&mut RecorderReader> {
        Some(&mut self.reader)
    }

    fn finished(&mut self) -> bool {
        *self.observed.lock().unwrap() = Some((self.reader.state(), self.reader.is_paused()));
        true
    }
}

#[test]
fn build_session_clears_stale_pause_and_run_honors_immediate_pause() {
    // Stale pause on the initial reader is cleared before returning.
    let (mut recorder_a, reader_a) = recorder(1, settings(16)).unwrap();
    reader_a.pause();
    let destination = Destination::default();
    let wav = WavRecording::from_writer(destination.clone(), 1, 48_000).unwrap();
    let session = RecordingSession::start(reader_a, wav).unwrap();
    assert!(!session.status().paused);
    observe::<f32>(&mut recorder_a, &[&[0.5, -0.5]]);
    wait_for(&session, |status| status.written_frames == 2);
    let summary = session.finish().unwrap();
    assert_eq!(summary.written_frames, 2);
    assert_wav(&destination, &[0.5, -0.5]);

    // If pause() lands before the worker enters run(), run() must honor
    // pause_requested instead of clearing the gate.
    let (_recorder_b, reader_b) = moiren_engine::recorder::recorder(1, settings(16)).unwrap();
    let shared = Shared {
        stop: AtomicBool::new(false),
        pause_requested: AtomicBool::new(true),
        current_pause: Mutex::new(Some(reader_b.pause_handle())),
        status: Mutex::new(RecordingStatus {
            state: RecordingState::Recording,
            paused: false,
            written_frames: 0,
            stats: reader_b.stats(),
            error: None,
        }),
    };
    let observed = Arc::new(Mutex::new(None));
    let mut source = InspectOnFinishSource {
        reader: reader_b,
        observed: Arc::clone(&observed),
    };
    let mut sink = WavRecording::from_writer(Destination::default(), 1, 48_000).unwrap();
    let mut scratch = vec![0.0; DRAIN_CHUNK_FRAMES];
    let written = run(&mut source, &mut sink, 1, &mut scratch, &shared).unwrap();
    assert_eq!(written, 0);
    assert_eq!(
        *observed.lock().unwrap(),
        Some((RecorderState::Recording, true)),
        "run() must keep the reader paused when pause_requested is true"
    );
}

#[test]
fn rebind_install_preserves_pause_requested_in_both_directions() {
    let (_tx, incoming) = mpsc::channel();
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        pause_requested: AtomicBool::new(true),
        current_pause: Mutex::new(None),
        status: Mutex::new(RecordingStatus {
            state: RecordingState::Recording,
            paused: false,
            written_frames: 0,
            stats: RecorderStats {
                accepted_frames: 0,
                read_frames: 0,
                dropped_frames: 0,
                state: RecorderState::Stopped,
            },
            error: None,
        }),
    });
    let mut source = RebindSource {
        current: None,
        incoming,
        closed: Arc::new(AtomicBool::new(false)),
        shared: Arc::clone(&shared),
    };

    // Case 1: pause_requested == true propagates onto an unpaused replacement.
    let (mut rec1, next1) = recorder(1, settings(16)).unwrap();
    source.install(next1);
    let installed1 = source.current.as_ref().unwrap();
    assert_eq!(installed1.state(), RecorderState::Recording);
    assert!(installed1.is_paused());
    observe::<f32>(&mut rec1, &[&[9.0]]);
    assert_eq!(installed1.stats().accepted_frames, 0);
    shared
        .current_pause
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .resume();
    assert!(!installed1.is_paused());

    // Case 2: pause_requested == false clears a stale pause on the replacement.
    shared.pause_requested.store(false, Ordering::SeqCst);
    let (mut rec2, next2) = moiren_engine::recorder::recorder(1, settings(16)).unwrap();
    next2.pause();
    source.install(next2);
    let installed2 = source.current.as_ref().unwrap();
    assert_eq!(installed2.state(), RecorderState::Recording);
    assert!(!installed2.is_paused());
    observe::<f32>(&mut rec2, &[&[1.0, 2.0]]);
    assert_eq!(installed2.stats().accepted_frames, 2);
    shared
        .current_pause
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .pause();
    assert!(installed2.is_paused());
}

#[test]
fn rebind_source_ignores_pending_reader_during_stop_and_settle() {
    let (tx, incoming) = mpsc::channel();
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(true),
        pause_requested: AtomicBool::new(false),
        current_pause: Mutex::new(None),
        status: Mutex::new(RecordingStatus {
            state: RecordingState::Stopping,
            paused: false,
            written_frames: 0,
            stats: RecorderStats {
                accepted_frames: 0,
                read_frames: 0,
                dropped_frames: 0,
                state: RecorderState::Stopped,
            },
            error: None,
        }),
    });
    let (mut rec, pending) = recorder(1, settings(16)).unwrap();
    pending.stop();
    observe::<f32>(&mut rec, &[&[1.0, 2.0]]);
    assert_eq!(pending.state(), RecorderState::Stopped);
    tx.send(pending).unwrap();

    let mut source = RebindSource {
        current: None,
        incoming,
        closed: Arc::new(AtomicBool::new(false)),
        shared,
    };
    assert!(source.reader().is_none());
    settle_source(&mut source);
    assert!(source.current_reader().is_none());
    let still_pending = source
        .incoming
        .try_recv()
        .expect("pending reader untouched");
    assert_eq!(still_pending.state(), RecorderState::Stopped);
    assert_eq!(still_pending.queued_frames(), 0);
}
