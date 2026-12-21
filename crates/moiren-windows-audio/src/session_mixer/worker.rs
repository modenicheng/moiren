use super::meters::MeterWorker;
use super::r#move::{QueuedMove, WaitingMove, begin_move, observe_move};
use super::rows::{Admission, ObservedSession, Targets, group_sessions, valid_scalar};
use super::*;
use crate::{
    negotiation::{
        activate, device_enumerator, device_id, device_is_active, endpoint_data_flow, get_device,
        session_enumerator, session_process_id,
    },
    process_loopback::{ProcessIdentity, ancestor_ids, process_parent_ids},
    win32_raii::{Apartment, Process, take_string},
};
use moiren_engine::threads::{ThreadClass, register_thread};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{Arc, Mutex, atomic::AtomicBool, mpsc},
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
            IAudioSessionNotification_Impl, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume,
            eRender,
        },
    },
    core::{AgileReference, Error, HRESULT, Interface, PWSTR, Ref, Result, implement},
};

const REFRESH: Duration = Duration::from_millis(250);
const MAX_PENDING_WRITES: usize = 64;
const MAX_MOVES: usize = 16;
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
            .filter(|admission| admission.token == request.target_identity && source != *admission)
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
pub(super) struct Mailbox {
    pub(super) targets: Targets,
    pub(super) snapshot: Arc<Sessions>,
    pub(super) writes: VecDeque<Write>,
    monitoring: BTreeSet<String>,
    clip_resets: Vec<ClipReset>,
    moves: VecDeque<QueuedMove>,
    moves_in_flight: usize,
    move_updates: BTreeMap<u64, MoveStatus>,
    listener: Option<Thread>,
    pub(super) stopped: bool,
}

impl Mailbox {
    pub(super) fn replace_targets(&mut self, endpoints: Vec<(String, [u64; 3])>) {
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

    pub(super) fn enqueue(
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

    pub(super) fn is_current(&self, write: &Write) -> bool {
        !self.stopped && self.targets.admitted.get(&write.endpoint) == Some(&write.admission)
    }
}

struct ClipReset {
    endpoint: String,
    generation: u64,
    instances: Vec<String>,
}

pub(super) struct Write {
    pub(super) endpoint: String,
    pub(super) admission: Admission,
    pub(super) generation: u64,
    pub(super) instances: Vec<String>,
    pub(super) value: SessionWrite,
}

/// Borrowed view of the endpoint states a mixer pass could publish.
///
/// Mirrors the supervisor's `HostStateInputs`/`apply_to` shape (audit 04-7):
/// the published map is compared against the live endpoint states by
/// reference, and rows are cloned only when the content actually differs.
pub(super) struct SnapshotInputs<'a> {
    endpoints: &'a BTreeMap<String, Endpoint>,
    expected: &'a BTreeMap<String, Admission>,
}

impl<'a> SnapshotInputs<'a> {
    pub(super) fn new(
        endpoints: &'a BTreeMap<String, Endpoint>,
        expected: &'a BTreeMap<String, Admission>,
    ) -> Self {
        Self {
            endpoints,
            expected,
        }
    }

    /// Replace the published snapshot only when its content differs from the
    /// borrowed endpoints admitted at both the start and the current mailbox
    /// state. Returns whether a new snapshot was published.
    pub(super) fn apply_to(
        &self,
        published: &mut Arc<Sessions>,
        admitted: &BTreeMap<String, Admission>,
    ) -> bool {
        if self.matches(published, admitted) {
            return false;
        }
        *published = Arc::new(self.build(admitted));
        true
    }

    fn matches(&self, published: &Sessions, admitted: &BTreeMap<String, Admission>) -> bool {
        let mut count = 0;
        for (id, entry) in self.endpoints {
            if admitted.get(id) != self.expected.get(id) {
                continue;
            }
            count += 1;
            if published.get(id) != Some(&entry.state) {
                return false;
            }
        }
        published.len() == count
    }

    fn build(&self, admitted: &BTreeMap<String, Admission>) -> Sessions {
        self.endpoints
            .iter()
            .filter(|(id, _)| admitted.get(*id) == self.expected.get(*id))
            .map(|(id, entry)| (id.clone(), entry.state.clone()))
            .collect()
    }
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
        {
            let mut mailbox = mailbox.lock().unwrap();
            let state = &mut *mailbox;
            let inputs = SnapshotInputs::new(&endpoints, &targets);
            let metadata_changed = inputs.apply_to(&mut state.snapshot, &state.targets.admitted);
            let routes_changed = !updates.is_empty();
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
                    .or_insert_with(|| (read_application_icon(&process.executable_path), false));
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
    if let (Some(render_sessions), Ok(parents)) = (render_sessions.as_ref(), process_parent_ids()) {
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
) -> std::result::Result<BTreeMap<u32, BTreeSet<String>>, SessionMixerError> {
    let devices = active_render_ids()?;
    subscriptions.retain(|id, _| devices.contains(id) && !admitted.contains_key(id));
    let mut observed = BTreeMap::<u32, BTreeSet<String>>::new();
    for id in devices {
        let subscription = if let Some(endpoint) = admitted.get(&id) {
            endpoint
                .subscription
                .as_ref()
                .ok_or(SessionMixerError::SessionObservationUnavailable)?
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

fn active_render_ids() -> std::result::Result<BTreeSet<String>, SessionMixerError> {
    // SAFETY: All endpoint enumerators belong to the mixer MTA.
    unsafe {
        let enumerator: IMMDeviceEnumerator = call("MMDeviceEnumerator", device_enumerator())?;
        let devices = call(
            "EnumAudioEndpoints",
            enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE),
        )?;
        (0..call("IMMDeviceCollection::GetCount", devices.GetCount())?)
            .map(|index| {
                let device = call("IMMDeviceCollection::Item", devices.Item(index))?;
                call("IMMDevice::GetId", device_id(&device))
            })
            .collect()
    }
}

pub(super) struct Endpoint {
    pub(super) admission: Admission,
    pub(super) state: EndpointSessions,
    pub(super) subscription: Option<Subscription>,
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

    pub(super) fn refresh(&mut self, id: &str, generation: &mut u64) {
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
                self.state.error = Some(error.to_string());
                self.subscription = None;
            }
        }
    }

    fn write(&mut self, write: &Write, mailbox: &Mutex<Mailbox>) {
        let result = (|| {
            if !self.state.permits(write.generation, &write.instances) {
                return Err(SessionMixerError::StaleWrite);
            }
            let subscription = self
                .subscription
                .as_ref()
                .ok_or(SessionMixerError::SubscriptionLost)?;
            subscription.write(&write.instances, write.value, || {
                mailbox.lock().unwrap().is_current(write)
            })
        })();
        self.state.write_error = result.err().map(|error| error.to_string());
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

pub(super) struct Subscription {
    pub(super) device: IMMDevice,
    manager: IAudioSessionManager2,
    callback: IAudioSessionNotification,
    created: Created,
    pub(super) sessions: BTreeMap<String, NativeSession>,
}

fn call<T>(
    operation: &'static str,
    result: Result<T>,
) -> std::result::Result<T, SessionMixerError> {
    result.map_err(|error| SessionMixerError::Com { operation, error })
}

impl Subscription {
    fn open(id: &str) -> std::result::Result<Self, SessionMixerError> {
        if id.is_empty() || id.contains('\0') {
            return Err(SessionMixerError::InvalidEndpointId);
        }
        // SAFETY: The MTA worker owns the enumerator, device and manager; the
        // shared lookup helper builds its own HSTRING for GetDevice.
        unsafe {
            let enumerator: IMMDeviceEnumerator = call("MMDeviceEnumerator", device_enumerator())?;
            let device = call(
                "IMMDeviceEnumerator::GetDevice",
                get_device(&enumerator, id),
            )?;
            if call("IMMEndpoint::GetDataFlow", endpoint_data_flow(&device))? != eRender {
                return Err(SessionMixerError::NotRenderEndpoint);
            }
            check_active(&device)?;
            let manager: IAudioSessionManager2 = call("IAudioSessionManager2", activate(&device))?;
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

    fn gather(&mut self) -> std::result::Result<(), SessionMixerError> {
        check_active(&self.device)?;
        // SAFETY: Owned MTA interfaces. Creation notification is registered before the
        // first enumerator/GetCount. GetCount enables delivery; the enumerator alone
        // need not include sessions already delivered to the callback.
        unsafe {
            let enumerator = call("GetSessionEnumerator", session_enumerator(&self.manager))?;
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

    fn observe(&mut self) -> std::result::Result<Vec<ApplicationSession>, SessionMixerError> {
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

    pub(super) fn row_processes(&self, row: &ApplicationSession) -> Option<Vec<Process>> {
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
            if let std::collections::btree_map::Entry::Vacant(entry) = processes.entry(identity.pid)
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

    pub(super) fn active_instances(&self, processes: &[Process]) -> BTreeSet<String> {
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
    ) -> std::result::Result<(), SessionMixerError> {
        check_active(&self.device)?;
        // Preflight the entire group before making any changes. Core Audio has no
        // group transaction: a later setter can still fail after an earlier success.
        let mut targets = Vec::with_capacity(ids.len());
        for id in ids {
            let session = self
                .sessions
                .get(id)
                .ok_or(SessionMixerError::SessionDisappeared)?;
            if session.live()?.is_none() {
                return Err(SessionMixerError::SessionExpired);
            }
            targets.push(
                session
                    .volume
                    .as_ref()
                    .ok_or(SessionMixerError::VolumeUnavailable)?,
            );
        }
        for target in targets {
            if !still_current() {
                return Err(SessionMixerError::AdmissionRetired);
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
        if let Err(error) = unsafe { self.manager.UnregisterSessionNotification(&self.callback) } {
            log::warn!(target: "moiren::audio::session_mixer", "UnregisterSessionNotification: {error}");
        }
    }
}

pub(super) fn check_active(device: &IMMDevice) -> std::result::Result<(), SessionMixerError> {
    // SAFETY: The device is held by the calling MTA.
    if !call("IMMDevice::GetState", device_is_active(device))? {
        return Err(SessionMixerError::EndpointLost);
    }
    Ok(())
}

pub(super) struct NativeSession {
    control: IAudioSessionControl2,
    volume: Option<ISimpleAudioVolume>,
    kind: SessionRowKind,
    process: Option<Process>,
    name: Option<String>,
    pub(super) active: bool,
}

fn track_session(
    sessions: &mut BTreeMap<String, NativeSession>,
    control: IAudioSessionControl,
) -> std::result::Result<(), SessionMixerError> {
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
    fn live(&self) -> std::result::Result<Option<bool>, SessionMixerError> {
        // SAFETY: The worker owns this control in its MTA.
        match call("IAudioSessionControl::GetState", unsafe {
            self.control.GetState()
        })? {
            ACTIVE => Ok(Some(true)),
            INACTIVE => Ok(Some(false)),
            EXPIRED => Ok(None),
            _ => Err(SessionMixerError::UnrecognizedSessionState),
        }
    }

    pub(super) fn matches(&self, identity: &ProcessIdentity) -> bool {
        self.kind == SessionRowKind::Application
            && self.process.as_ref().is_some_and(|process| {
                process.identity.same_process(identity) && matches!(process.exited(), Ok(false))
            })
    }

    fn active_render_pid(&self) -> std::result::Result<Option<u32>, SessionMixerError> {
        if self.live()? != Some(true) {
            return Ok(None);
        }
        // SAFETY: The MTA owns this control, and GetProcessId writes into a valid u32.
        unsafe {
            match self.control.IsSystemSoundsSession() {
                S_OK => Ok(None),
                S_FALSE => {
                    let (status, pid) = session_process_id(&self.control);
                    if status == S_OK && pid != 0 {
                        Ok(Some(pid))
                    } else {
                        Err(SessionMixerError::SessionWithoutUniqueProcess)
                    }
                }
                status => call("IsSystemSoundsSession", status.ok()).map(|()| None),
            }
        }
    }
    fn observe(&mut self) -> std::result::Result<Option<ObservedSession<'_>>, SessionMixerError> {
        let Some(active) = self.live()? else {
            return Ok(None);
        };
        self.active = active;
        // SAFETY: Queries use owned MTA interfaces; raw GetProcessId outputs to a
        // valid u32 so S_OK can be distinguished from a multi-process result.
        unsafe {
            let system = self.control.IsSystemSoundsSession();
            let kind = if system == S_OK {
                SessionRowKind::System
            } else if system == S_FALSE {
                let (status, pid) = session_process_id(&self.control);
                match status {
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
                    read_value("ISimpleAudioVolume::GetMute", v.GetMute())?.map(|v| v.as_bool()),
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

fn read_value<T>(
    operation: &'static str,
    result: Result<T>,
) -> std::result::Result<Option<T>, SessionMixerError> {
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
