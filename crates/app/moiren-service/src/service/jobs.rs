use super::{BackendError, CatalogBackend, DeviceCatalog, DispatchError};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle, Thread},
};
pub type Job = Box<dyn FnOnce() + Send>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobPriority {
    Prepare,
    Cleanup,
    PluginScan,
    /// Whole-file console analysis of the highlighted media track (peaks,
    /// tags, cover). Its own single-slot lane: one analysis decodes a whole
    /// file and can run for seconds, so it must neither block nor be blocked
    /// by imports and plugin scans.
    MediaAnalysis,
}
struct Lane {
    sender: Option<SyncSender<Job>>,
    busy: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Lane {
    fn new(name: &str) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Job>(1);
        let busy = Arc::new(AtomicBool::new(false));
        let flag = busy.clone();
        let thread_guard = moiren_engine::threads::register_thread(
            name,
            moiren_engine::threads::ThreadClass::Control,
        );
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            thread_guard.enter();
            while let Ok(job) = receiver.recv() {
                // Unwinding disposes job captures on this worker and releases
                // completion reservations; keep the lane usable afterward.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                flag.store(false, Ordering::Release);
            }
        })?;
        Ok(Self {
            sender: Some(sender),
            busy,
            thread: Some(thread),
        })
    }
    fn submit(&self, job: Job) -> Result<(), (DispatchError, Job)> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err((DispatchError::Busy, job));
        }
        let Some(sender) = &self.sender else {
            self.busy.store(false, Ordering::Release);
            return Err((DispatchError::Disconnected, job));
        };
        match sender.try_send(job) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.busy.store(false, Ordering::Release);
                match e {
                    TrySendError::Full(job) => Err((DispatchError::Busy, job)),
                    TrySendError::Disconnected(job) => Err((DispatchError::Disconnected, job)),
                }
            }
        }
    }

    fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for Lane {
    fn drop(&mut self) {
        self.sender.take();
        self.join();
    }
}

/// Preparation, cleanup, plugin scans, and media analyses have independent
/// single-slot lanes. Never put owned sessions into the convenience API: use
/// `try_submit_owned` and retain refusals instead.
pub struct JobPool {
    prepare: Lane,
    cleanup: Lane,
    plugin_scan: Lane,
    media_analysis: Lane,
}
impl JobPool {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            prepare: Lane::new("app-prepare")?,
            cleanup: Lane::new("app-cleanup")?,
            plugin_scan: Lane::new("app-plugin-scan")?,
            media_analysis: Lane::new("app-media-analysis")?,
        })
    }
    pub fn try_submit(&mut self, priority: JobPriority, job: Job) -> Result<(), DispatchError> {
        self.try_submit_owned(priority, job)
            .map_err(|(error, _)| error)
    }
    pub fn try_submit_owned(
        &mut self,
        priority: JobPriority,
        job: Job,
    ) -> Result<(), (DispatchError, Job)> {
        match priority {
            JobPriority::Prepare => &self.prepare,
            JobPriority::Cleanup => &self.cleanup,
            JobPriority::PluginScan => &self.plugin_scan,
            JobPriority::MediaAnalysis => &self.media_analysis,
        }
        .submit(job)
    }
    pub fn is_idle(&self) -> bool {
        [
            &self.prepare,
            &self.cleanup,
            &self.plugin_scan,
            &self.media_analysis,
        ]
        .iter()
        .all(|lane| !lane.busy.load(Ordering::Acquire))
    }
    /// Close and join fixed workers after all submitted jobs have drained.
    pub fn shutdown(&mut self) {
        let mut lanes = [
            &mut self.prepare,
            &mut self.cleanup,
            &mut self.plugin_scan,
            &mut self.media_analysis,
        ];
        for lane in &mut lanes {
            lane.sender.take();
        }
        for lane in lanes {
            lane.join();
        }
    }
    pub fn reap_finished(&mut self) {
        for lane in [
            &mut self.prepare,
            &mut self.cleanup,
            &mut self.plugin_scan,
            &mut self.media_analysis,
        ] {
            if lane
                .thread
                .as_ref()
                .is_some_and(|thread| thread.is_finished())
            {
                lane.join();
            }
        }
    }
}
impl Drop for JobPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}
/// Reserve completion storage before dispatching an owned prepare/cleanup job.
/// Reservations plus queued results share the fixed eight-slot budget.
pub struct CompletionQueue<T> {
    receiver: Receiver<T>,
    port: CompletionPort<T>,
}
pub struct CompletionPort<T> {
    sender: SyncSender<T>,
    credits: Arc<AtomicUsize>,
    wake: Thread,
}
impl<T> Clone for CompletionPort<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            credits: self.credits.clone(),
            wake: self.wake.clone(),
        }
    }
}
pub struct CompletionPermit<T> {
    port: CompletionPort<T>,
    used: bool,
}
impl<T> CompletionQueue<T> {
    pub fn new(wake: Thread) -> Self {
        let (sender, receiver) = mpsc::sync_channel(8);
        Self {
            receiver,
            port: CompletionPort {
                sender,
                credits: Arc::new(AtomicUsize::new(8)),
                wake,
            },
        }
    }
    pub fn port(&self) -> CompletionPort<T> {
        self.port.clone()
    }
    pub fn try_recv(&self) -> Option<T> {
        let item = self.receiver.try_recv().ok()?;
        self.port.credits.fetch_add(1, Ordering::Release);
        Some(item)
    }
    pub fn outstanding(&self) -> usize {
        8 - self.port.credits.load(Ordering::Acquire)
    }
}
impl<T> CompletionPort<T> {
    pub fn try_reserve(&self) -> Result<CompletionPermit<T>, DispatchError> {
        self.credits
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .map_err(|_| DispatchError::Busy)?;
        Ok(CompletionPermit {
            port: self.clone(),
            used: false,
        })
    }
}
impl<T> CompletionPermit<T> {
    /// On receiver failure ownership returns to the worker, which must dispose it.
    pub fn send(mut self, item: T) -> Result<(), T> {
        match self.port.sender.try_send(item) {
            Ok(()) => {
                self.used = true;
                self.port.wake.unpark();
                Ok(())
            }
            Err(TrySendError::Disconnected(item) | TrySendError::Full(item)) => Err(item),
        }
    }
    pub fn send_or_dispose(self, item: T, dispose: impl FnOnce(T)) {
        if let Err(item) = self.send(item) {
            dispose(item);
        }
    }
}
impl<T> Drop for CompletionPermit<T> {
    fn drop(&mut self) {
        if !self.used {
            self.port.credits.fetch_add(1, Ordering::Release);
            self.port.wake.unpark();
        }
    }
}
/// Serialize initial discovery, notifications, and periodic reconciliation
/// through one background job. A refused submission leaves a refresh pending.
pub struct CatalogRefresher {
    requested: bool,
    running: bool,
    last_started: Option<std::time::Instant>,
}

impl CatalogRefresher {
    pub fn new(requested: bool) -> Self {
        Self {
            requested,
            running: false,
            last_started: None,
        }
    }
    pub fn request(&mut self) {
        self.requested = true;
    }
    pub fn is_running(&self) -> bool {
        self.running
    }
    /// Mark the in-flight refresh as consumed; call once per completion.
    pub fn finished(&mut self) {
        self.running = false;
    }
    pub fn poll<T: Send + 'static>(
        &mut self,
        exiting: bool,
        backend: Option<&Arc<dyn CatalogBackend>>,
        queue: &CompletionQueue<T>,
        pool: &mut JobPool,
        wrap: impl Fn(Result<DeviceCatalog, BackendError>) -> T + Send + 'static,
    ) {
        if exiting || self.running {
            return;
        }
        let Some(backend) = backend else {
            return;
        };
        self.requested |= backend.take_change()
            || backend.refresh_interval().is_some_and(|interval| {
                self.last_started
                    .is_some_and(|start| start.elapsed() >= interval)
            });
        if !self.requested {
            return;
        }
        let Ok(credit) = queue.port().try_reserve() else {
            return;
        };
        let backend = backend.clone();
        let job: Job = Box::new(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.catalog()))
                    .unwrap_or_else(|_| Err(BackendError::new("catalog", "backend panicked")));
            credit.send_or_dispose(wrap(result), drop);
        });
        if pool.try_submit_owned(JobPriority::Prepare, job).is_ok() {
            self.running = true;
            self.requested = false;
            self.last_started = Some(std::time::Instant::now());
        }
    }
}
