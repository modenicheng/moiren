//! Meter playback with the existing process loopback capture bridge.
use super::ApplicationLevel;
use crate::{
    SessionDuration, StopSignal,
    process_loopback::{ProcessIdentity, ProcessLoopbackOptions, start_process_capture_with_stop},
};
use moiren_engine::threads::{ThreadClass, register_thread};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) type ProcessKey = (u32, u64, u64);
pub(super) const MAX_METERS: usize = 16;
const TICK: Duration = Duration::from_millis(10);
const RETRY_DELAY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct MeterWorker {
    captures: BTreeMap<ProcessKey, Meter>,
    retiring: Vec<JoinHandle<()>>,
    retry_at: BTreeMap<ProcessKey, Instant>,
}

impl MeterWorker {
    pub(super) fn set_processes(&mut self, wanted: BTreeMap<ProcessKey, ProcessIdentity>) {
        let now = Instant::now();
        self.retiring.retain(|thread| !thread.is_finished());
        self.retry_at.retain(|key, _| wanted.contains_key(key));
        self.captures.retain(|key, meter| {
            let finished = meter.worker.as_ref().is_some_and(JoinHandle::is_finished);
            if wanted.contains_key(key) {
                if !finished {
                    return true;
                }
                self.retry_at.insert(*key, now + RETRY_DELAY);
            }
            if let Some(worker) = meter.stop()
                && !finished
            {
                self.retiring.push(worker);
            }
            false
        });
        let mut remaining = MAX_METERS.saturating_sub(self.captures.len() + self.retiring.len());
        for (key, process) in wanted {
            if remaining == 0 {
                break;
            }
            if self.retry_at.get(&key).is_some_and(|retry| now < *retry) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = self.captures.entry(key) {
                if let Some(capture) = Meter::start(process) {
                    entry.insert(capture);
                    self.retry_at.remove(&key);
                    remaining -= 1;
                } else {
                    self.retry_at.insert(key, now + RETRY_DELAY);
                }
            }
        }
    }

    pub(super) fn take(&self, key: ProcessKey) -> (Option<[ApplicationLevel; 2]>, [bool; 2]) {
        let Some(meter) = self.captures.get(&key) else {
            return (None, [false; 2]);
        };
        let mut window = meter.state.lock().unwrap();
        (window.take(), window.clip)
    }

    pub(super) fn reset(&self, key: ProcessKey) {
        if let Some(meter) = self.captures.get(&key) {
            meter.state.lock().unwrap().clip = [false; 2];
        }
    }
}

struct Meter {
    stop: StopSignal,
    state: Arc<Mutex<Window>>,
    worker: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
}

impl Meter {
    fn start(target: ProcessIdentity) -> Option<Self> {
        let stop = StopSignal::new().ok()?;
        let state = Arc::new(Mutex::new(Window::default()));
        let meter_stop = stop.clone();
        let meter_state = state.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let registration = register_thread("moiren-app-meter", ThreadClass::Control);
        let worker = thread::Builder::new()
            .name("moiren-app-meter".into())
            .spawn(move || {
                registration.enter();
                let options = ProcessLoopbackOptions {
                    target,
                    latency_telemetry: Default::default(),
                    duration: SessionDuration::UntilStopped,
                    buffer_duration_frames: None,
                };
                if let Ok(mut capture) =
                    start_process_capture_with_stop(options, meter_stop.clone())
                {
                    while !worker_cancelled.load(Ordering::Acquire)
                        && !capture.session.is_finished()
                    {
                        {
                            let mut window = meter_state.lock().unwrap();
                            capture
                                .source
                                .drain_native_samples(|samples| window.record(samples));
                        }
                        thread::sleep(TICK);
                    }
                }
                *meter_state.lock().unwrap() = Window::default();
            })
            .ok()?;
        Some(Self {
            stop,
            state,
            worker: Some(worker),
            cancelled,
        })
    }

    fn stop(&mut self) -> Option<JoinHandle<()>> {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.stop.request_stop();
        self.worker.take()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[derive(Default)]
struct Window {
    peaks: [f32; 2],
    sums: [f64; 2],
    clip: [bool; 2],
    frames: usize,
}

impl Window {
    fn record(&mut self, stereo: [f32; 2]) {
        for (ch, sample) in stereo.into_iter().enumerate() {
            self.peaks[ch] = self.peaks[ch].max(sample.abs());
            self.sums[ch] += f64::from(sample).powi(2);
            self.clip[ch] |= sample.abs() >= 1.0;
        }
        self.frames += 1;
    }

    fn take(&mut self) -> Option<[ApplicationLevel; 2]> {
        if self.frames == 0 {
            return None;
        }
        let levels = std::array::from_fn(|ch| ApplicationLevel {
            peak: self.peaks[ch],
            rms: (self.sums[ch] / self.frames as f64).sqrt() as f32,
            clip: self.clip[ch],
        });
        self.frames = 0;
        self.peaks = [0.0; 2];
        self.sums = [0.0; 2];
        Some(levels)
    }
}

#[cfg(test)]
#[test]
fn stereo_peak_rms_and_clip_stay_independent() {
    let mut window = Window::default();
    window.record([0.0, -1.0]);
    window.record([0.5, 0.0]);
    let [left, right] = window.take().unwrap();
    assert_eq!(left.peak, 0.5);
    assert_eq!(left.rms, (0.125f32).sqrt());
    assert!(!left.clip);
    assert_eq!(right.peak, 1.0);
    assert!(right.clip);
    assert!(window.take().is_none());
    window.record([0.0, 0.0]);
    assert!(window.take().unwrap()[1].clip);
}
