//! Control-side mixer for caller-admitted live VAD render endpoints.
//!
//! A detached MTA owns session subscriptions and Windows output preferences.
//! The public methods are for control/UI threads, not audio callbacks.

#[cfg(any(windows, test))]
use std::collections::BTreeMap;
use std::{path::Path, sync::Arc};

#[cfg(windows)]
mod icons;
pub(crate) mod meter_readings;
#[cfg(windows)]
mod meters;
#[cfg(any(windows, test))]
pub use meter_readings::ApplicationPublisher;
pub use meter_readings::{ApplicationMeter, ApplicationWindow};
#[cfg(windows)]
mod policy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveFailure {
    Unsupported,
    Unavailable,
    Busy,
    SourceChanged,
    TargetChanged,
    ProcessChanged,
    PolicyRejected,
    PartialWrite,
    SavedButUnconfirmed,
    StreamNotObserved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStatus {
    Pending,
    WaitingForStream,
    Applied,
    Failed(MoveFailure),
}

/// One scalar write applied to every session of an application row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SessionWrite {
    /// Master volume in `0..=1`.
    Volume(f32),
    /// Session mute.
    Mute(bool),
}

#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct MoveApplication {
    pub token: u64,
    pub endpoint: String,
    pub generation: u64,
    pub row_key: String,
    pub instances: Vec<String>,
    pub target: String,
    pub target_identity: [u64; 3],
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ApplicationLevel {
    pub peak: f32,
    pub rms: f32,
    pub clip: bool,
}

#[cfg(windows)]
mod native {
    use super::*;
    use super::{meters::MeterWorker, policy::Policy};
    use crate::{
        process_loopback::{ProcessIdentity, ancestor_ids, process_parent_ids},
        win32_raii::{Apartment, Process, take_string},
    };
    use moiren_engine::threads::{ThreadClass, register_thread};
    use std::{
        collections::{BTreeSet, VecDeque},
        io,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread::{self, Thread},
        time::{Duration, Instant},
    };
    use windows::{
        Win32::{
            Foundation::{E_FAIL, S_FALSE, S_OK},
            Media::Audio::{
                AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING,
                AudioSessionStateActive as ACTIVE, AudioSessionStateExpired as EXPIRED,
                AudioSessionStateInactive as INACTIVE, DEVICE_STATE_ACTIVE, IAudioSessionControl,
                IAudioSessionControl2, IAudioSessionManager2, IAudioSessionNotification,
                IAudioSessionNotification_Impl, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
                ISimpleAudioVolume, MMDeviceEnumerator, eRender,
            },
            System::Com::{CLSCTX_ALL, CoCreateInstance},
        },
        core::{
            AgileReference, Error, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Ref, Result,
            implement,
        },
    };

    const REFRESH: Duration = Duration::from_millis(250);
    const MAX_PENDING_WRITES: usize = 64;
    const MAX_MOVES: usize = 16;
    const MOVE_TIMEOUT: Duration = Duration::from_secs(12);
    // AUDCLNT_SUCCESS(0x00d) from audioclient.h, missing from the Rust bindings.
    const AUDCLNT_S_NO_SINGLE_PROCESS: HRESULT = HRESULT(0x0889_000d);
    type Sessions = BTreeMap<String, EndpointSessions>;
    type MoveUpdates = Vec<(u64, MoveStatus)>;

    /// Control-side handle to a detached Core Audio session worker.
    pub struct SessionMixer {
        mailbox: Arc<Mutex<Mailbox>>,
        worker: Thread,
    }

    impl SessionMixer {
        /// Starts the worker and checks MTA initialization. No device is opened here.
        pub fn start() -> io::Result<Self> {
            const NAME: &str = "moiren-session-mixer";
            let mailbox = Arc::new(Mutex::new(Mailbox::default()));
            let inbox = mailbox.clone();
            let (ready, started) = mpsc::channel();
            let registration = register_thread(NAME, ThreadClass::Control);
            let worker = thread::Builder::new().name(NAME.into()).spawn(move || {
                registration.enter();
                match Apartment::new() {
                    Ok(_apartment) => {
                        if ready.send(Ok(())).is_ok() {
                            run(&inbox);
                        }
                    }
                    Err(error) => {
                        let _ = ready.send(Err(io::Error::other(error)));
                    }
                }
            })?;
            started.recv().map_err(io::Error::other)??;
            Ok(Self {
                mailbox,
                worker: worker.thread().clone(),
            })
        }

        /// Replaces the admitted set. IDs must be distinct live VAD render MMDevice IDs.
        /// A changed identity retires the subscription even if its endpoint ID is reused.
        /// This never waits for COM or for the worker to process the update.
        pub fn set_endpoints(&self, endpoints: Vec<(String, [u64; 3])>) {
            let mut mailbox = self.mailbox.lock().unwrap();
            if endpoints.len() != mailbox.targets.admitted.len()
                || endpoints.iter().any(|(id, token)| {
                    mailbox
                        .targets
                        .admitted
                        .get(id)
                        .is_none_or(|admission| admission.token != *token)
                })
            {
                mailbox.replace_targets(endpoints);
                self.worker.unpark();
            }
        }

        /// Wakes this control thread when session metadata or route updates change.
        pub fn set_listener(&self, listener: Thread) {
            self.mailbox.lock().unwrap().listener = Some(listener);
        }

        pub fn set_monitoring(&self, endpoints: Vec<String>) {
            let endpoints = endpoints.into_iter().collect();
            let mut state = self.mailbox.lock().unwrap();
            if state.monitoring != endpoints {
                state.monitoring = endpoints;
                self.worker.unpark();
            }
        }

        pub fn reset_clip(&self, endpoint: String, generation: u64, mut instances: Vec<String>) {
            instances.sort_unstable();
            let mut state = self.mailbox.lock().unwrap();
            if state.clip_resets.len() < MAX_PENDING_WRITES {
                state.clip_resets.push(ClipReset {
                    endpoint,
                    generation,
                    instances,
                });
                self.worker.unpark();
            }
        }

        pub fn queue_move(
            &self,
            mut request: MoveApplication,
        ) -> std::result::Result<Arc<AtomicBool>, MoveFailure> {
            request.instances.sort_unstable();
            let mut state = self.mailbox.lock().unwrap();
            if state.moves_in_flight >= MAX_MOVES {
                return Err(MoveFailure::Busy);
            }
            let source = state
                .targets
                .admitted
                .get(&request.endpoint)
                .copied()
                .ok_or(MoveFailure::SourceChanged)?;
            let target = state
                .targets
                .admitted
                .get(&request.target)
                .copied()
                .filter(|admission| {
                    admission.token == request.target_identity && source != *admission
                })
                .ok_or(MoveFailure::TargetChanged)?;
            let cancel = Arc::new(AtomicBool::new(false));
            state.moves.push_back(QueuedMove {
                request,
                source,
                target,
                cancel: cancel.clone(),
            });
            state.moves_in_flight += 1;
            self.worker.unpark();
            Ok(cancel)
        }

        pub fn snapshot_and_move_updates(&self) -> (Arc<Sessions>, MoveUpdates) {
            let mut state = self.mailbox.lock().unwrap();
            let updates = std::mem::take(&mut state.move_updates);
            state.moves_in_flight -= updates
                .values()
                .filter(|status| matches!(status, MoveStatus::Applied | MoveStatus::Failed(_)))
                .count();
            (state.snapshot.clone(), updates.into_iter().collect())
        }

        /// Enqueues one scalar write for the complete row from the given generation.
        /// `true` reports queue admission only; Core Audio readback reports application.
        pub fn write(
            &self,
            endpoint: String,
            generation: u64,
            mut instances: Vec<String>,
            value: SessionWrite,
        ) -> bool {
            instances.sort_unstable();
            let enqueued = self
                .mailbox
                .lock()
                .unwrap()
                .enqueue(endpoint, generation, instances, value);
            if enqueued {
                self.worker.unpark();
            }
            enqueued
        }
    }

    impl Drop for SessionMixer {
        fn drop(&mut self) {
            let mut state = self.mailbox.lock().unwrap();
            state.stopped = true;
            for endpoint in state.snapshot.values() {
                endpoint
                    .rows
                    .iter()
                    .filter_map(|row| row.meter.as_ref())
                    .for_each(ApplicationMeter::retire);
            }
            self.worker.unpark();
        }
    }

    #[derive(Default)]
    struct Mailbox {
        targets: Targets,
        snapshot: Arc<Sessions>,
        writes: VecDeque<Write>,
        monitoring: BTreeSet<String>,
        clip_resets: Vec<ClipReset>,
        moves: VecDeque<QueuedMove>,
        moves_in_flight: usize,
        move_updates: BTreeMap<u64, MoveStatus>,
        listener: Option<Thread>,
        stopped: bool,
    }

    impl Mailbox {
        fn replace_targets(&mut self, endpoints: Vec<(String, [u64; 3])>) {
            let previous = self.targets.replace(endpoints);
            let admitted = &self.targets.admitted;
            let unchanged = |id: &String| admitted.get(id) == previous.get(id);
            if self.snapshot.keys().any(|id| !unchanged(id)) {
                Arc::make_mut(&mut self.snapshot).retain(|id, endpoint| {
                    if unchanged(id) {
                        return true;
                    }
                    endpoint
                        .rows
                        .iter()
                        .filter_map(|row| row.meter.as_ref())
                        .for_each(ApplicationMeter::retire);
                    false
                });
            }
            self.writes
                .retain(|write| admitted.get(&write.endpoint) == Some(&write.admission));
        }

        fn enqueue(
            &mut self,
            endpoint: String,
            generation: u64,
            instances: Vec<String>,
            value: SessionWrite,
        ) -> bool {
            // The public entry points never queue an out-of-range scalar.
            if matches!(value, SessionWrite::Volume(volume) if !valid_scalar(volume)) {
                return false;
            }
            let Some(&admission) = self.targets.admitted.get(&endpoint) else {
                return false;
            };
            if !self
                .snapshot
                .get(&endpoint)
                .is_some_and(|state| state.permits(generation, &instances))
            {
                return false;
            }
            // Replace a pending drag update for this exact row, never replay a backlog for it.
            self.writes.retain(|write| {
                write.endpoint != endpoint
                    || write.generation != generation
                    || write.instances != instances
            });
            if self.writes.len() == MAX_PENDING_WRITES {
                return false;
            }
            self.writes.push_back(Write {
                endpoint,
                admission,
                generation,
                instances,
                value,
            });
            true
        }

        fn is_current(&self, write: &Write) -> bool {
            !self.stopped && self.targets.admitted.get(&write.endpoint) == Some(&write.admission)
        }
    }

    struct ClipReset {
        endpoint: String,
        generation: u64,
        instances: Vec<String>,
    }

    #[derive(Clone)]
    struct QueuedMove {
        request: MoveApplication,
        source: Admission,
        target: Admission,
        cancel: Arc<AtomicBool>,
    }

    struct WaitingMove {
        request: QueuedMove,
        processes: Vec<Process>,
        baseline: BTreeSet<String>,
        deadline: Instant,
    }

    impl QueuedMove {
        fn validate(&self, state: &Mailbox) -> std::result::Result<(), MoveFailure> {
            if state.stopped
                || self.cancel.load(Ordering::Acquire)
                || state.targets.admitted.get(&self.request.endpoint) != Some(&self.source)
            {
                return Err(MoveFailure::SourceChanged);
            }
            if state.targets.admitted.get(&self.request.target) != Some(&self.target) {
                return Err(MoveFailure::TargetChanged);
            }
            Ok(())
        }
    }

    struct Write {
        endpoint: String,
        admission: Admission,
        generation: u64,
        instances: Vec<String>,
        value: SessionWrite,
    }

    #[cfg(test)]
    #[test]
    fn replacement_drops_queued_writes_and_invalidates_a_dequeued_write() {
        let id = "endpoint".to_owned();
        let instance = vec!["session".to_owned()];
        let mut mailbox = Mailbox::default();
        mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
        mailbox.snapshot = Arc::new(BTreeMap::from([(
            id.clone(),
            EndpointSessions {
                native_identity: [1, 2, 3],
                generation: 5,
                rows: vec![ApplicationSession {
                    key: "instance:session".to_owned(),
                    kind: SessionRowKind::Unknown,
                    name: None,
                    icon: None,
                    instances: instance.clone(),
                    active: true,
                    can_move: false,
                    meter: None,
                    volume: Some(0.6),
                    mixed: false,
                    muted: false,
                }],
                error: None,
                write_error: None,
            },
        )]));
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.2)));
        let dequeued = mailbox.writes.pop_front().unwrap();
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.3)));
        mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
        assert!(mailbox.is_current(&dequeued));
        assert_eq!(mailbox.writes.len(), 1);
        assert!(!mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(1.5)));
        assert_eq!(mailbox.writes.len(), 1);
        let held = mailbox.snapshot.clone();

        mailbox.replace_targets(vec![(id.clone(), [1, 2, 4])]);
        assert!(mailbox.writes.is_empty());
        assert!(mailbox.snapshot.is_empty());
        assert_eq!(held[&id].native_identity, [1, 2, 3]);
        assert!(!mailbox.is_current(&dequeued));
        assert!(!mailbox.enqueue(id.clone(), 5, instance, SessionWrite::Volume(0.7)));
        mailbox.replace_targets(vec![(id, [1, 2, 3])]);
        assert!(!mailbox.is_current(&dequeued));
    }

    #[cfg(test)]
    #[test]
    fn a_mute_write_replaces_the_rows_pending_write() {
        let id = "endpoint".to_owned();
        let instance = vec!["session".to_owned()];
        let mut mailbox = Mailbox::default();
        mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
        mailbox.snapshot = Arc::new(BTreeMap::from([(
            id.clone(),
            EndpointSessions {
                native_identity: [1, 2, 3],
                generation: 5,
                rows: vec![ApplicationSession {
                    key: "instance:session".to_owned(),
                    kind: SessionRowKind::Unknown,
                    name: None,
                    icon: None,
                    instances: instance.clone(),
                    active: true,
                    can_move: false,
                    meter: None,
                    volume: Some(0.6),
                    mixed: false,
                    muted: false,
                }],
                error: None,
                write_error: None,
            },
        )]));
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.4)));
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Mute(true)));
        assert_eq!(mailbox.writes.len(), 1);
        assert!(matches!(mailbox.writes[0].value, SessionWrite::Mute(true)));
        let write = &mailbox.writes[0];
        assert_eq!(write.endpoint, id);
        assert_eq!(write.generation, 5);
        assert_eq!(write.instances, instance);
    }

    #[cfg(test)]
    #[test]
    fn route_rejects_a_replaced_target_and_a_cancelled_source() {
        let mut state = Mailbox::default();
        let admissions = || vec![("source".into(), [1, 0, 0]), ("target".into(), [2, 0, 0])];
        state.replace_targets(admissions());
        let request = QueuedMove {
            request: MoveApplication {
                token: 1,
                endpoint: "source".into(),
                generation: 1,
                row_key: "application".into(),
                instances: vec!["session".into()],
                target: "target".into(),
                target_identity: [2, 0, 0],
            },
            source: state.targets.admitted["source"],
            target: state.targets.admitted["target"],
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(request.validate(&state), Ok(()));
        state.replace_targets(vec![("source".into(), [1, 0, 0])]);
        state.replace_targets(admissions());
        assert_eq!(request.validate(&state), Err(MoveFailure::TargetChanged));
        request.cancel.store(true, Ordering::Release);
        assert_eq!(request.validate(&state), Err(MoveFailure::SourceChanged));
    }

    fn run(mailbox: &Mutex<Mailbox>) {
        let mut endpoints = BTreeMap::<String, Endpoint>::new();
        let mut generation = 0;
        let mut next_poll = Instant::now();
        let mut moves = Vec::<WaitingMove>::new();
        let mut policy = None;
        let mut meters = MeterWorker::default();
        let mut render_subscriptions = BTreeMap::new();
        let mut previous_monitoring = BTreeSet::new();
        let mut icons = BTreeMap::new();
        loop {
            let (targets, write, queued, monitoring, resets) = {
                let mut state = mailbox.lock().unwrap();
                if state.stopped {
                    return;
                }
                (
                    state.targets.admitted.clone(),
                    state.writes.pop_front(),
                    state.moves.pop_front(),
                    state.monitoring.clone(),
                    std::mem::take(&mut state.clip_resets),
                )
            };
            let previous_endpoints = endpoints.len();
            endpoints.retain(|id, entry| targets.get(id) == Some(&entry.admission));
            let endpoint_removed = endpoints.len() != previous_endpoints;
            let new_endpoint = targets.len() != endpoints.len();
            let poll = Instant::now() >= next_poll;
            let previous_generation = generation;
            for (id, admission) in &targets {
                let first = !endpoints.contains_key(id);
                let entry = endpoints
                    .entry(id.clone())
                    .or_insert_with(|| Endpoint::new(*admission, &mut generation));
                if first || poll {
                    entry.refresh(id, &mut generation);
                }
            }
            if poll {
                next_poll = Instant::now() + REFRESH;
            }
            if let Some(write) = write
                .as_ref()
                .filter(|w| mailbox.lock().unwrap().is_current(w))
                && let Some(entry) = endpoints.get_mut(&write.endpoint)
            {
                if !poll {
                    entry.refresh(&write.endpoint, &mut generation);
                }
                entry.write(write, mailbox);
                entry.refresh(&write.endpoint, &mut generation);
            }
            let mut updates = BTreeMap::new();
            if let Some(queued) = queued.as_ref() {
                let token = queued.request.token;
                let result = begin_move(
                    queued,
                    &mut endpoints,
                    &mut generation,
                    mailbox,
                    &mut policy,
                    &moves,
                );
                let status = match result {
                    Ok(waiting) => {
                        moves.push(waiting);
                        MoveStatus::WaitingForStream
                    }
                    Err(failure) => MoveStatus::Failed(failure),
                };
                updates.insert(token, status);
            }
            moves.retain(|waiting| {
                if let Some(status) = observe_move(waiting, &endpoints, mailbox) {
                    updates.insert(waiting.request.request.token, status);
                    false
                } else {
                    true
                }
            });
            if poll
                || new_endpoint
                || endpoint_removed
                || monitoring != previous_monitoring
                || generation != previous_generation
            {
                reconcile_meters(
                    &mut meters,
                    &mut endpoints,
                    &mut render_subscriptions,
                    &monitoring,
                );
                previous_monitoring = monitoring;
            }
            for reset in resets {
                if let Some(endpoint) = endpoints.get(&reset.endpoint)
                    && endpoint.state.generation == reset.generation
                    && let Some(meter) = endpoint
                        .state
                        .rows
                        .iter()
                        .find(|row| row.instances == reset.instances)
                        .and_then(|row| row.meter.as_ref())
                {
                    meter.reset_clip();
                }
            }
            update_icons(&mut endpoints, &mut icons);
            let rows: Sessions = endpoints
                .iter()
                .map(|(id, entry)| (id.clone(), entry.state.clone()))
                .collect();
            {
                let mut state = mailbox.lock().unwrap();
                let current: Sessions = rows
                    .into_iter()
                    .filter(|(id, _)| state.targets.admitted.get(id) == targets.get(id))
                    .collect();
                let metadata_changed = *state.snapshot != current;
                let routes_changed = !updates.is_empty();
                if metadata_changed {
                    state.snapshot = Arc::new(current);
                }
                state.move_updates.extend(updates);
                if (metadata_changed || routes_changed)
                    && let Some(listener) = &state.listener
                {
                    listener.unpark();
                }
            }
            if write.is_none() && queued.is_none() {
                thread::park_timeout(next_poll.saturating_duration_since(Instant::now()));
            }
        }
    }

    fn begin_move(
        queued: &QueuedMove,
        endpoints: &mut BTreeMap<String, Endpoint>,
        generation: &mut u64,
        mailbox: &Mutex<Mailbox>,
        policy: &mut Option<Policy>,
        waiting: &[WaitingMove],
    ) -> std::result::Result<WaitingMove, MoveFailure> {
        let request = &queued.request;
        queued.validate(&mailbox.lock().unwrap())?;
        let source = endpoints
            .get_mut(&request.endpoint)
            .ok_or(MoveFailure::SourceChanged)?;
        source.refresh(&request.endpoint, generation);
        let row = source
            .state
            .rows
            .iter()
            .find(|row| {
                source.state.generation == request.generation
                    && row.key == request.row_key
                    && row.instances == request.instances
            })
            .ok_or(MoveFailure::SourceChanged)?;
        let subscription = source
            .subscription
            .as_ref()
            .ok_or(MoveFailure::SourceChanged)?;
        let processes = subscription
            .row_processes(row)
            .ok_or(MoveFailure::ProcessChanged)?;
        let source_device = subscription.device.clone();
        if waiting
            .iter()
            .any(|other| other.request.request.row_key == request.row_key)
        {
            return Err(MoveFailure::Busy);
        }
        let target = endpoints
            .get_mut(&request.target)
            .ok_or(MoveFailure::TargetChanged)?;
        target.refresh(&request.target, generation);
        let subscription = target
            .subscription
            .as_ref()
            .ok_or(MoveFailure::TargetChanged)?;
        let baseline = subscription.active_instances(&processes);
        let pids: Vec<_> = processes
            .iter()
            .map(|process| process.identity.pid)
            .collect();
        if policy.is_none() {
            *policy = Some(Policy::open()?);
        }
        policy
            .as_ref()
            .unwrap()
            .set_output(&pids, &request.target, || {
                queued.validate(&mailbox.lock().unwrap())?;
                check_active(&source_device).map_err(|_| MoveFailure::SourceChanged)?;
                check_active(&subscription.device).map_err(|_| MoveFailure::TargetChanged)?;
                validate_processes(&processes)
            })?;
        Ok(WaitingMove {
            request: queued.clone(),
            processes,
            baseline,
            deadline: Instant::now() + MOVE_TIMEOUT,
        })
    }

    fn validate_processes(processes: &[Process]) -> std::result::Result<(), MoveFailure> {
        if processes
            .iter()
            .any(|process| process.exited().unwrap_or(true))
        {
            return Err(MoveFailure::ProcessChanged);
        }
        Ok(())
    }

    fn observe_move(
        waiting: &WaitingMove,
        endpoints: &BTreeMap<String, Endpoint>,
        mailbox: &Mutex<Mailbox>,
    ) -> Option<MoveStatus> {
        let queued = &waiting.request;
        if queued.validate(&mailbox.lock().unwrap()).is_err()
            || validate_processes(&waiting.processes).is_err()
        {
            return Some(MoveStatus::Failed(MoveFailure::SavedButUnconfirmed));
        }
        let request = &queued.request;
        let source = endpoints
            .get(&request.endpoint)
            .and_then(|e| e.subscription.as_ref());
        let target = endpoints
            .get(&request.target)
            .and_then(|e| e.subscription.as_ref());
        if let (Some(source), Some(target)) = (source, target)
            && source.active_instances(&waiting.processes).is_empty()
            && waiting.processes.iter().all(|process| {
                target.sessions.iter().any(|(id, session)| {
                    !waiting.baseline.contains(id)
                        && session.active
                        && session.matches(&process.identity)
                })
            })
        {
            return Some(MoveStatus::Applied);
        }
        (Instant::now() >= waiting.deadline)
            .then_some(MoveStatus::Failed(MoveFailure::StreamNotObserved))
    }

    type IconCache = BTreeMap<(u32, u64), (Option<Arc<ApplicationIcon>>, bool)>;

    fn update_icons(endpoints: &mut BTreeMap<String, Endpoint>, cache: &mut IconCache) {
        for endpoint in endpoints.values_mut() {
            let Some(subscription) = &endpoint.subscription else {
                continue;
            };
            for row in &mut endpoint.state.rows {
                if row.kind != SessionRowKind::Application {
                    continue;
                }
                row.icon = None;
                for process in row
                    .instances
                    .iter()
                    .filter_map(|id| subscription.sessions.get(id))
                    .filter(|session| session.kind == SessionRowKind::Application)
                    .filter_map(|session| session.process.as_ref())
                {
                    let identity = &process.identity;
                    let (icon, observed) = cache
                        .entry((identity.pid, identity.creation_time_100ns))
                        .or_insert_with(|| {
                            (read_application_icon(&process.executable_path), false)
                        });
                    *observed = true;
                    if row.icon.is_none() {
                        row.icon = icon.clone();
                    }
                }
            }
        }
        // Keep successful reads and misses while any admitted endpoint observes the process.
        cache.retain(|_, (_, observed)| std::mem::take(observed));
    }

    fn reconcile_meters(
        meters: &mut MeterWorker,
        endpoints: &mut BTreeMap<String, Endpoint>,
        render_subscriptions: &mut BTreeMap<String, Subscription>,
        monitoring: &BTreeSet<String>,
    ) {
        if monitoring.is_empty() {
            meters.set_processes(BTreeMap::new());
            render_subscriptions.clear();
            for endpoint in endpoints.values_mut() {
                for row in &mut endpoint.state.rows {
                    row.meter = None;
                }
            }
            return;
        }
        // The process loopback source is not endpoint-specific. Require a
        // unique active render endpoint and no unidentifiable active session
        // for this PID elsewhere before attributing the sample to a row.
        let render_sessions = all_render_sessions(endpoints, render_subscriptions).ok();
        let mut wanted = BTreeMap::new();
        let mut rows = BTreeMap::new();
        if let (Some(render_sessions), Ok(parents)) =
            (render_sessions.as_ref(), process_parent_ids())
        {
            for (id, endpoint) in endpoints.iter().filter(|(id, _)| monitoring.contains(*id)) {
                if let Some(subscription) = endpoint.subscription.as_ref() {
                    for row in endpoint.state.rows.iter().filter(|row| row.can_move) {
                        if let Some(process) = subscription.single_meter_process(row)
                            && render_sessions
                                .get(&process.pid)
                                .is_some_and(|devices| devices.len() == 1 && devices.contains(id))
                            && render_sessions.keys().all(|pid| {
                                *pid == process.pid
                                    || !ancestor_ids(&parents, *pid).contains(&process.pid)
                            })
                        {
                            let key = (
                                process.pid,
                                process.creation_time_100ns,
                                endpoint.admission.serial,
                            );
                            wanted.insert(key, process);
                            rows.insert((id.clone(), row.key.clone()), key);
                        }
                    }
                }
            }
        }
        let readings = meters.set_processes(wanted);
        for (id, endpoint) in endpoints {
            for row in &mut endpoint.state.rows {
                let reading = rows
                    .get(&(id.clone(), row.key.clone()))
                    .and_then(|key| readings.get(key));
                row.meter = reading.cloned();
            }
        }
    }

    fn all_render_sessions(
        admitted: &BTreeMap<String, Endpoint>,
        subscriptions: &mut BTreeMap<String, Subscription>,
    ) -> std::result::Result<BTreeMap<u32, BTreeSet<String>>, String> {
        let devices = active_render_ids()?;
        subscriptions.retain(|id, _| devices.contains(id) && !admitted.contains_key(id));
        let mut observed = BTreeMap::<u32, BTreeSet<String>>::new();
        for id in devices {
            let subscription = if let Some(endpoint) = admitted.get(&id) {
                endpoint
                    .subscription
                    .as_ref()
                    .ok_or("Virtual endpoint session observation unavailable")?
            } else {
                if !subscriptions.contains_key(&id) {
                    subscriptions.insert(id.clone(), Subscription::open(&id)?);
                }
                let subscription = subscriptions.get_mut(&id).expect("inserted subscription");
                if let Err(error) = subscription.observe() {
                    subscriptions.remove(&id);
                    return Err(error);
                }
                subscription
            };
            for session in subscription.sessions.values() {
                if let Some(pid) = session.active_render_pid()? {
                    observed.entry(pid).or_default().insert(id.clone());
                }
            }
        }
        Ok(observed)
    }

    fn active_render_ids() -> std::result::Result<BTreeSet<String>, String> {
        // SAFETY: All endpoint enumerators belong to the mixer MTA.
        unsafe {
            let enumerator: IMMDeviceEnumerator = call(
                "MMDeviceEnumerator",
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL),
            )?;
            let devices = call(
                "EnumAudioEndpoints",
                enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE),
            )?;
            (0..call("IMMDeviceCollection::GetCount", devices.GetCount())?)
                .map(|index| {
                    let device = call("IMMDeviceCollection::Item", devices.Item(index))?;
                    let id = call("IMMDevice::GetId", device.GetId())?;
                    call("MMDevice identifier", take_string(id))
                })
                .collect()
        }
    }

    struct Endpoint {
        admission: Admission,
        state: EndpointSessions,
        subscription: Option<Subscription>,
    }

    fn bump(generation: &mut u64) -> u64 {
        *generation += 1;
        *generation
    }

    impl Endpoint {
        fn new(admission: Admission, generation: &mut u64) -> Self {
            Self {
                admission,
                state: EndpointSessions {
                    native_identity: admission.token,
                    generation: bump(generation),
                    rows: Vec::new(),
                    error: None,
                    write_error: None,
                },
                subscription: None,
            }
        }

        fn refresh(&mut self, id: &str, generation: &mut u64) {
            let result = (|| {
                if self.subscription.is_none() {
                    self.subscription = Some(Subscription::open(id)?);
                }
                self.subscription.as_mut().unwrap().observe()
            })();
            match result {
                Ok(mut rows) => {
                    if self.state.error.take().is_some() || !self.state.same_membership(&rows) {
                        self.state.generation = bump(generation);
                    } else {
                        for (next, previous) in rows.iter_mut().zip(&mut self.state.rows) {
                            next.meter = previous.meter.take();
                        }
                    }
                    self.state.rows = rows;
                }
                Err(error) => {
                    if self.state.error.is_none() {
                        self.state.generation = bump(generation);
                        log::warn!(target: "moiren::audio::session_mixer", "{error}");
                    }
                    self.state.rows.clear();
                    self.state.error = Some(error);
                    self.subscription = None;
                }
            }
        }

        fn write(&mut self, write: &Write, mailbox: &Mutex<Mailbox>) {
            let result = (|| {
                if !self.state.permits(write.generation, &write.instances) {
                    return Err(
                        "session mixer write: stale generation or row membership".to_owned()
                    );
                }
                let subscription = self
                    .subscription
                    .as_ref()
                    .ok_or("session mixer write: no subscription")?;
                subscription.write(&write.instances, write.value, || {
                    mailbox.lock().unwrap().is_current(write)
                })
            })();
            self.state.write_error = result.err();
        }
    }

    type Created = mpsc::Receiver<Result<AgileReference<IAudioSessionControl>>>;

    #[implement(IAudioSessionNotification)]
    struct SessionCreated(mpsc::Sender<Result<AgileReference<IAudioSessionControl>>>);

    impl IAudioSessionNotification_Impl for SessionCreated_Impl {
        fn OnSessionCreated(&self, session: Ref<IAudioSessionControl>) -> Result<()> {
            // Hold a marshaled reference, not an apartment-bound pointer. No session queries,
            // unregister, or waiting for the owner on Core Audio's notification thread.
            let reference = session.ok().and_then(AgileReference::new);
            let _ = self.0.send(reference);
            Ok(())
        }
    }

    struct Subscription {
        device: IMMDevice,
        manager: IAudioSessionManager2,
        callback: IAudioSessionNotification,
        created: Created,
        sessions: BTreeMap<String, NativeSession>,
    }

    fn call<T>(operation: &str, result: Result<T>) -> std::result::Result<T, String> {
        result.map_err(|e| format!("{operation}: {e}"))
    }

    impl Subscription {
        fn open(id: &str) -> std::result::Result<Self, String> {
            if id.is_empty() || id.contains('\0') {
                return Err("MMDevice endpoint ID is empty or contains NUL".into());
            }
            // SAFETY: The MTA worker owns the enumerator, device and manager. HSTRING
            // keeps the NUL-terminated endpoint ID alive across GetDevice.
            unsafe {
                let enumerator: IMMDeviceEnumerator = call(
                    "MMDeviceEnumerator",
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL),
                )?;
                let id = HSTRING::from(id);
                let device = call(
                    "IMMDeviceEnumerator::GetDevice",
                    enumerator.GetDevice(PCWSTR(id.as_ptr())),
                )?;
                let endpoint: IMMEndpoint = call("IMMEndpoint", device.cast())?;
                if call("IMMEndpoint::GetDataFlow", endpoint.GetDataFlow())? != eRender {
                    return Err("MMDevice endpoint is not a render endpoint".into());
                }
                check_active(&device)?;
                let manager: IAudioSessionManager2 =
                    call("IAudioSessionManager2", device.Activate(CLSCTX_ALL, None))?;
                let (sender, created) = mpsc::channel();
                let callback: IAudioSessionNotification = SessionCreated(sender).into();
                call(
                    "RegisterSessionNotification",
                    manager.RegisterSessionNotification(&callback),
                )?;
                Ok(Self {
                    device,
                    manager,
                    callback,
                    created,
                    sessions: BTreeMap::new(),
                })
            }
        }

        fn gather(&mut self) -> std::result::Result<(), String> {
            check_active(&self.device)?;
            // SAFETY: Owned MTA interfaces. Creation notification is registered before the
            // first enumerator/GetCount. GetCount enables delivery; the enumerator alone
            // need not include sessions already delivered to the callback.
            unsafe {
                let enumerator = call("GetSessionEnumerator", self.manager.GetSessionEnumerator())?;
                for index in 0..call("IAudioSessionEnumerator::GetCount", enumerator.GetCount())? {
                    let control = call(
                        "IAudioSessionEnumerator::GetSession",
                        enumerator.GetSession(index),
                    )?;
                    track_session(&mut self.sessions, control)?;
                }
            }
            for reference in self.created.try_iter() {
                let reference = call("Retain new audio session", reference)?;
                track_session(
                    &mut self.sessions,
                    call("Resolve new audio session", reference.resolve())?,
                )?;
            }
            Ok(())
        }

        fn observe(&mut self) -> std::result::Result<Vec<ApplicationSession>, String> {
            self.gather()?;
            let mut expired = Vec::new();
            let mut observed = BTreeMap::new();
            for (id, session) in &mut self.sessions {
                match session.observe()? {
                    Some(readback) => {
                        observed.insert(id.as_str(), readback);
                    }
                    None => expired.push(id.clone()),
                }
            }
            let rows = group_sessions(observed);
            for id in expired {
                self.sessions.remove(&id);
            }
            Ok(rows)
        }

        fn single_meter_process(&self, row: &ApplicationSession) -> Option<ProcessIdentity> {
            let mut active = row
                .instances
                .iter()
                .filter_map(|id| self.sessions.get(id))
                .filter(|session| session.active);
            let process = active.next()?.process.as_ref()?;
            if !active.all(|session| session.matches(&process.identity)) {
                return None;
            }
            Some(process.identity.clone())
        }

        fn row_processes(&self, row: &ApplicationSession) -> Option<Vec<Process>> {
            if row.kind != SessionRowKind::Application || !row.active {
                return None;
            }
            let mut processes = BTreeMap::new();
            for id in &row.instances {
                let session = self.sessions.get(id)?;
                if !session.active {
                    continue;
                }
                let identity = &session.process.as_ref()?.identity;
                if identity.pid == std::process::id() || !session.matches(identity) {
                    return None;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    processes.entry(identity.pid)
                {
                    let process = Process::open(identity.pid).ok()?;
                    if !identity.same_process(&process.identity) || process.exited().ok()? {
                        return None;
                    }
                    entry.insert(process);
                }
            }
            (!processes.is_empty()).then(|| processes.into_values().collect())
        }

        fn active_instances(&self, processes: &[Process]) -> BTreeSet<String> {
            self.sessions
                .iter()
                .filter(|(_, session)| {
                    session.active
                        && processes
                            .iter()
                            .any(|process| session.matches(&process.identity))
                })
                .map(|(id, _)| id.clone())
                .collect()
        }

        fn write(
            &self,
            ids: &[String],
            value: SessionWrite,
            still_current: impl Fn() -> bool,
        ) -> std::result::Result<(), String> {
            check_active(&self.device)?;
            // Preflight the entire group before making any changes. Core Audio has no
            // group transaction: a later setter can still fail after an earlier success.
            let mut targets = Vec::with_capacity(ids.len());
            for id in ids {
                let session = self
                    .sessions
                    .get(id)
                    .ok_or("session mixer write: session disappeared")?;
                if session.live()?.is_none() {
                    return Err("session mixer write: session expired".into());
                }
                targets.push(
                    session
                        .volume
                        .as_ref()
                        .ok_or("session mixer write: volume interface unavailable")?,
                );
            }
            for target in targets {
                if !still_current() {
                    return Err("session mixer write: endpoint admission retired".into());
                }
                // SAFETY: The worker retains the validated session volume interface;
                // null requests no event context, so other volume listeners see a
                // user change. A volume write leaves session mute untouched.
                match value {
                    SessionWrite::Volume(volume) => {
                        call("ISimpleAudioVolume::SetMasterVolume", unsafe {
                            target.SetMasterVolume(volume, std::ptr::null())
                        })?
                    }
                    SessionWrite::Mute(muted) => call("ISimpleAudioVolume::SetMute", unsafe {
                        target.SetMute(muted, std::ptr::null())
                    })?,
                }
            }
            Ok(())
        }
    }

    impl Drop for Subscription {
        fn drop(&mut self) {
            // SAFETY: Drop runs on the owning MTA before its apartment is uninitialized.
            if let Err(error) =
                unsafe { self.manager.UnregisterSessionNotification(&self.callback) }
            {
                log::warn!(target: "moiren::audio::session_mixer", "UnregisterSessionNotification: {error}");
            }
        }
    }

    fn check_active(device: &IMMDevice) -> std::result::Result<(), String> {
        // SAFETY: The device is held by the calling MTA.
        if call("IMMDevice::GetState", unsafe { device.GetState() })? != DEVICE_STATE_ACTIVE {
            return Err("MMDevice endpoint is no longer active".into());
        }
        Ok(())
    }

    struct NativeSession {
        control: IAudioSessionControl2,
        volume: Option<ISimpleAudioVolume>,
        kind: SessionRowKind,
        process: Option<Process>,
        name: Option<String>,
        active: bool,
    }

    fn track_session(
        sessions: &mut BTreeMap<String, NativeSession>,
        control: IAudioSessionControl,
    ) -> std::result::Result<(), String> {
        let control: IAudioSessionControl2 = call("IAudioSessionControl2", control.cast())?;
        // SAFETY: The control is held in the MTA. Core Audio returns task memory;
        // read_session_string rejects null and transfers ownership to take_string.
        let id = call(
            "GetSessionInstanceIdentifier",
            read_session_string(unsafe { control.GetSessionInstanceIdentifier() }),
        )?;
        sessions.entry(id).or_insert_with(|| NativeSession {
            volume: control.cast().ok(),
            control,
            kind: SessionRowKind::Unknown,
            process: None,
            name: None,
            active: false,
        });
        Ok(())
    }

    fn read_session_string(result: Result<PWSTR>) -> Result<String> {
        let ptr = result?;
        if ptr.is_null() {
            return Err(Error::from_hresult(E_FAIL));
        }
        let text = take_string(ptr)?;
        if text.is_empty() {
            return Err(Error::from_hresult(E_FAIL));
        }
        Ok(text)
    }

    impl NativeSession {
        fn live(&self) -> std::result::Result<Option<bool>, String> {
            // SAFETY: The worker owns this control in its MTA.
            match call("IAudioSessionControl::GetState", unsafe {
                self.control.GetState()
            })? {
                ACTIVE => Ok(Some(true)),
                INACTIVE => Ok(Some(false)),
                EXPIRED => Ok(None),
                _ => Err("IAudioSessionControl::GetState: unrecognized state".into()),
            }
        }

        fn matches(&self, identity: &ProcessIdentity) -> bool {
            self.kind == SessionRowKind::Application
                && self.process.as_ref().is_some_and(|process| {
                    process.identity.same_process(identity) && matches!(process.exited(), Ok(false))
                })
        }

        fn active_render_pid(&self) -> std::result::Result<Option<u32>, String> {
            if self.live()? != Some(true) {
                return Ok(None);
            }
            // SAFETY: The MTA owns this control, and GetProcessId writes into a valid u32.
            unsafe {
                match self.control.IsSystemSoundsSession() {
                    S_OK => Ok(None),
                    S_FALSE => {
                        let mut pid = 0;
                        let status =
                            (self.control.vtable().GetProcessId)(self.control.as_raw(), &mut pid);
                        if status == S_OK && pid != 0 {
                            Ok(Some(pid))
                        } else {
                            Err("Active audio session has no unique process".into())
                        }
                    }
                    status => call("IsSystemSoundsSession", status.ok()).map(|()| None),
                }
            }
        }
        fn observe(&mut self) -> std::result::Result<Option<ObservedSession<'_>>, String> {
            let Some(active) = self.live()? else {
                return Ok(None);
            };
            self.active = active;
            // SAFETY: Queries use owned MTA interfaces; raw GetProcessId outputs to a
            // valid u32 so S_OK can be distinguished from a multi-process result.
            unsafe {
                let system = self.control.IsSystemSoundsSession();
                let mut pid = 0;
                let kind = if system == S_OK {
                    SessionRowKind::System
                } else if system == S_FALSE {
                    match (self.control.vtable().GetProcessId)(self.control.as_raw(), &mut pid) {
                        S_OK if pid != 0 => {
                            // An inactive session can outlive its process; never first
                            // attribute it to whatever process now owns that PID.
                            if self.process.is_none() && active {
                                self.process = Process::open(pid).ok().filter(|process| {
                                    matches!(process.exited(), Ok(false))
                                        && !process.executable_path.as_os_str().is_empty()
                                });
                            }
                            if self
                                .process
                                .as_ref()
                                .is_some_and(|process| process.identity.pid == pid)
                            {
                                SessionRowKind::Application
                            } else {
                                SessionRowKind::Unknown
                            }
                        }
                        // Core Audio returns the creator PID, not an application identity.
                        AUDCLNT_S_NO_SINGLE_PROCESS => SessionRowKind::Shared,
                        _ => SessionRowKind::Unknown,
                    }
                } else {
                    SessionRowKind::Unknown
                };
                let process = self
                    .process
                    .as_ref()
                    .filter(|_| kind == SessionRowKind::Application);
                if self.kind != kind || self.name.is_none() {
                    self.name = process
                        .map(|process| process.identity.executable_name.clone())
                        .or_else(|| read_session_string(self.control.GetDisplayName()).ok());
                    self.kind = kind;
                }
                let (volume, mute) = if let Some(v) = &self.volume {
                    (
                        read_value("ISimpleAudioVolume::GetMasterVolume", v.GetMasterVolume())?
                            .filter(|v| valid_scalar(*v)),
                        read_value("ISimpleAudioVolume::GetMute", v.GetMute())?
                            .map(|v| v.as_bool()),
                    )
                } else {
                    (None, None)
                };
                Ok(Some(ObservedSession {
                    kind: self.kind,
                    application: process.map(|process| process.executable_path.as_path()),
                    movable: process.is_some_and(|process| {
                        process.identity.pid != std::process::id()
                            && matches!(process.exited(), Ok(false))
                    }),
                    name: self.name.as_deref(),
                    active,
                    volume,
                    mute,
                }))
            }
        }
    }

    fn read_value<T>(operation: &str, result: Result<T>) -> std::result::Result<Option<T>, String> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error)
                if matches!(
                    error.code(),
                    AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_SERVICE_NOT_RUNNING
                ) =>
            {
                call(operation, Err(error))
            }
            Err(_) => Ok(None),
        }
    }
}
#[cfg(windows)]
pub use native::SessionMixer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRowKind {
    Application,
    Unknown,
    Shared,
    System,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ApplicationIcon {
    pub width: u32,
    pub height: u32,
    /// Top-down packed BGRA8 pixels with straight alpha and no row padding.
    pub bgra: Box<[u8]>,
}

/// Reads the primary icon resource from an executable file. Call on a control thread.
#[cfg(windows)]
pub fn read_application_icon(path: &Path) -> Option<Arc<ApplicationIcon>> {
    icons::extract(path).map(Arc::new)
}

/// Executable icon extraction is unavailable on this platform.
#[cfg(not(windows))]
pub fn read_application_icon(_path: &Path) -> Option<Arc<ApplicationIcon>> {
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApplicationSession {
    /// UI key scoped to this endpoint. Do not persist it.
    pub key: String,
    pub kind: SessionRowKind,
    pub name: Option<String>,
    /// Primary executable icon, when observed for an application in this row.
    pub icon: Option<Arc<ApplicationIcon>>,
    /// Sorted Core Audio session instance identifiers, not process IDs.
    pub instances: Vec<String>,
    /// At least one instance was observed active.
    pub active: bool,
    pub can_move: bool,
    pub meter: Option<ApplicationMeter>,
    /// `None` if the observed scalars differ or any read is unavailable.
    pub volume: Option<f32>,
    /// At least two observed scalars differ.
    pub mixed: bool,
    /// Every instance was observed muted. False includes partial/unknown mute.
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EndpointSessions {
    /// Opaque native device identity supplied in the caller's admission.
    pub native_identity: [u64; 3],
    /// Invalidated by endpoint replacement, subscription loss or row membership changes.
    pub generation: u64,
    pub rows: Vec<ApplicationSession>,
    pub error: Option<String>,
    /// Last rejected/failed worker write, cleared on a successful write or new admission.
    pub write_error: Option<String>,
}

#[cfg(any(windows, test))]
impl EndpointSessions {
    fn permits(&self, generation: u64, sorted_instances: &[String]) -> bool {
        self.error.is_none()
            && self.generation == generation
            && self
                .rows
                .iter()
                .any(|row| row.instances == sorted_instances)
    }

    fn same_membership(&self, rows: &[ApplicationSession]) -> bool {
        self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(rows)
                .all(|(a, b)| a.key == b.key && a.kind == b.kind && a.instances == b.instances)
    }
}

#[cfg(any(windows, test))]
struct ObservedSession<'a> {
    kind: SessionRowKind,
    application: Option<&'a Path>,
    movable: bool,
    name: Option<&'a str>,
    active: bool,
    volume: Option<f32>,
    mute: Option<bool>,
}

#[cfg(any(windows, test))]
fn group_sessions(sessions: BTreeMap<&str, ObservedSession<'_>>) -> Vec<ApplicationSession> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (instance, session) in sessions {
        let key = match (session.kind, session.application) {
            (SessionRowKind::Application, Some(path)) => {
                format!("application:{}", path.display())
            }
            _ => format!("instance:{instance}"),
        };
        groups.entry(key).or_default().push((instance, session));
    }
    groups
        .into_iter()
        .map(|(key, sessions)| {
            let first = sessions.iter().find_map(|(_, session)| session.volume);
            let mixed = sessions
                .iter()
                .filter_map(|(_, session)| session.volume)
                .any(|volume| Some(volume) != first);
            let complete = sessions.iter().all(|(_, session)| session.volume.is_some());
            ApplicationSession {
                key,
                kind: sessions[0].1.kind,
                name: sessions
                    .iter()
                    .find_map(|(_, session)| session.name.map(str::to_owned)),
                icon: None,
                instances: sessions.iter().map(|(id, _)| (*id).to_owned()).collect(),
                active: sessions.iter().any(|(_, session)| session.active),
                can_move: sessions.iter().any(|(_, session)| session.active)
                    && sessions
                        .iter()
                        .filter(|(_, session)| session.active)
                        .all(|(_, session)| session.movable),
                meter: None,
                volume: if complete && !mixed { first } else { None },
                mixed,
                muted: sessions
                    .iter()
                    .all(|(_, session)| session.mute == Some(true)),
            }
        })
        .collect()
}

#[cfg(any(windows, test))]
fn valid_scalar(volume: f32) -> bool {
    (0.0..=1.0).contains(&volume)
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Admission {
    token: [u64; 3],
    serial: u64,
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct Targets {
    admitted: BTreeMap<String, Admission>,
    serial: u64,
}

#[cfg(any(windows, test))]
impl Targets {
    fn replace(&mut self, endpoints: Vec<(String, [u64; 3])>) -> BTreeMap<String, Admission> {
        let previous = std::mem::take(&mut self.admitted);
        for (id, token) in endpoints.into_iter().collect::<BTreeMap<_, _>>() {
            let admission = match previous.get(&id) {
                Some(previous) if previous.token == token => *previous,
                _ => {
                    self.serial += 1;
                    Admission {
                        token,
                        serial: self.serial,
                    }
                }
            };
            self.admitted.insert(id, admission);
        }
        previous
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observed<'a>(
        kind: SessionRowKind,
        application: Option<&'a str>,
        active: bool,
        volume: Option<f32>,
    ) -> ObservedSession<'a> {
        ObservedSession {
            kind,
            application: application.map(Path::new),
            name: Some("Player"),
            active,
            movable: kind == SessionRowKind::Application,
            volume,
            mute: Some(true),
        }
    }

    #[test]
    fn groups_by_full_identity_not_display_name_and_keeps_fallbacks_separate() {
        use SessionRowKind::*;
        let a = Some(r"C:\A\player.exe");
        let b = Some(r"C:\B\player.exe");
        let rows = group_sessions(BTreeMap::from([
            ("a1", observed(Application, a, false, Some(0.4))),
            ("a2", observed(Application, a, true, Some(0.4))),
            ("b", observed(Application, b, true, Some(0.7))),
            ("s1", observed(Shared, None, true, Some(0.3))),
            ("s2", observed(Shared, None, true, Some(0.3))),
            ("sys", observed(System, None, true, Some(0.5))),
            ("u1", observed(Unknown, None, false, None)),
            ("u2", observed(Unknown, None, false, None)),
        ]));
        assert_eq!(rows.len(), 7);
        let grouped = rows.iter().find(|row| row.instances.len() == 2).unwrap();
        assert_eq!(grouped.instances, ["a1", "a2"]);
        assert_eq!(grouped.volume, Some(0.4));
        assert!(grouped.active && grouped.muted);
        assert!(!grouped.mixed);
    }

    #[test]
    fn distinguishes_conflicting_readback_from_unavailable_readback() {
        let rows = group_sessions(BTreeMap::from([
            (
                "a1",
                observed(SessionRowKind::Application, Some("a"), true, Some(0.22)),
            ),
            (
                "a2",
                observed(SessionRowKind::Application, Some("a"), true, Some(0.81)),
            ),
            (
                "b1",
                observed(SessionRowKind::Application, Some("b"), true, Some(0.74)),
            ),
            (
                "b2",
                ObservedSession {
                    mute: None,
                    ..observed(SessionRowKind::Application, Some("b"), true, None)
                },
            ),
        ]));
        assert!(rows[0].mixed);
        assert_eq!(rows[0].volume, None);
        assert!(!rows[1].mixed);
        assert_eq!(rows[1].volume, None);
        assert!(!rows[1].muted);
    }

    #[test]
    fn a_write_requires_a_current_generation_and_one_complete_row() {
        let rows = group_sessions(BTreeMap::from([
            (
                "a1",
                observed(SessionRowKind::Application, Some("a"), true, Some(0.4)),
            ),
            (
                "a2",
                observed(SessionRowKind::Application, Some("a"), true, Some(0.4)),
            ),
            (
                "b1",
                observed(SessionRowKind::Unknown, None, true, Some(0.4)),
            ),
        ]));
        let endpoint = EndpointSessions {
            native_identity: [1, 2, 3],
            generation: 8,
            rows,
            error: None,
            write_error: None,
        };
        let allows = |generation, ids: &[&str]| {
            endpoint.permits(
                generation,
                &ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
            )
        };
        assert!(allows(8, &["a1", "a2"]));
        assert!(allows(8, &["b1"]));
        assert!(!allows(7, &["a1", "a2"]));
        assert!(!allows(8, &["a1"]));
        assert!(!allows(8, &["a1", "a2", "b1"]));
        assert!(!allows(8, &["a1", "a1"]));
        assert!(!allows(8, &[]));
        assert!(!valid_scalar(f32::NAN));
        assert!(!valid_scalar(1.01));
        assert!(endpoint.same_membership(&endpoint.rows));
        assert!(!endpoint.same_membership(&endpoint.rows[..1]));
    }

    #[test]
    fn observing_a_replacement_or_removal_retires_the_previous_admission() {
        let mut targets = Targets::default();
        let id = "endpoint".to_owned();
        targets.replace(vec![(id.clone(), [1, 2, 3])]);
        let first = targets.admitted[&id];
        targets.replace(vec![(id.clone(), [1, 2, 3])]);
        assert_eq!(targets.admitted[&id], first);
        targets.replace(vec![(id.clone(), [1, 2, 4])]);
        assert_ne!(targets.admitted[&id], first);
        targets.replace(vec![(id.clone(), [1, 2, 3])]);
        assert_ne!(targets.admitted[&id], first);
        let before_removal = targets.admitted[&id];
        targets.replace(Vec::new());
        targets.replace(vec![(id.clone(), [1, 2, 3])]);
        assert_ne!(targets.admitted[&id], before_removal);
    }
}
