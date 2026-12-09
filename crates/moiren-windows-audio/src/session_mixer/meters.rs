//! One ordinary process-loopback owner per admitted visible application.
use super::ApplicationMeter;
use crate::{
    StopSignal,
    process_loopback::{ProcessIdentity, meter::run},
};
use moiren_engine::threads::{ThreadClass, register_thread};
use std::{
    collections::BTreeMap,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) type ProcessKey = (u32, u64, u64);
pub(super) const MAX_METERS: usize = 16;
const RETRY_DELAY: Duration = Duration::from_secs(2);

type Wanted = BTreeMap<ProcessKey, ProcessIdentity>;

#[derive(Default)]
pub(super) struct MeterWorker {
    captures: BTreeMap<ProcessKey, Meter>,
    retiring: Vec<JoinHandle<()>>,
    retry_at: BTreeMap<ProcessKey, Instant>,
}

impl MeterWorker {
    pub(super) fn set_processes(
        &mut self,
        wanted: Wanted,
    ) -> BTreeMap<ProcessKey, ApplicationMeter> {
        let now = Instant::now();
        self.retiring.retain(|thread| !thread.is_finished());
        self.retry_at.retain(|key, _| wanted.contains_key(key));
        self.captures.retain(|key, meter| {
            let finished = meter.worker.as_ref().is_some_and(JoinHandle::is_finished);
            if wanted.contains_key(key) && !finished {
                return true;
            }
            if wanted.contains_key(key) {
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
                if let Some(meter) = Meter::start(process) {
                    entry.insert(meter);
                    self.retry_at.remove(&key);
                    remaining -= 1;
                } else {
                    self.retry_at.insert(key, now + RETRY_DELAY);
                }
            }
        }
        self.captures
            .iter()
            .map(|(key, meter)| (*key, meter.readings.clone()))
            .collect()
    }
}

struct Meter {
    stop: StopSignal,
    readings: ApplicationMeter,
    worker: Option<JoinHandle<()>>,
}

impl Meter {
    fn start(target: ProcessIdentity) -> Option<Self> {
        let stop = StopSignal::new().ok()?;
        let readings = ApplicationMeter::new();
        let capture_stop = stop.clone();
        let capture_readings = readings.clone();
        let registration = register_thread("moiren-app-meter", ThreadClass::Control);
        let worker = thread::Builder::new()
            .name("moiren-app-meter".into())
            .spawn(move || {
                registration.enter();
                if let Err(error) = run(target, &capture_stop, &capture_readings) {
                    log::debug!(target: "moiren::audio::session_mixer", "process meter stopped: {error}");
                }
                capture_readings.retire();
            })
            .ok()?;
        Some(Self {
            stop,
            readings,
            worker: Some(worker),
        })
    }

    fn stop(&mut self) -> Option<JoinHandle<()>> {
        self.readings.retire();
        let _ = self.stop.request_stop();
        self.worker.take()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        if let Some(worker) = self.stop()
            && !worker.is_finished()
        {
            drop(worker);
        }
    }
}
