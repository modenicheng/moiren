//! Control-side mixer for caller-admitted live VAD render endpoints.
//!
//! The mixer owns no audio streams and does not change endpoints, routes, or
//! mute. A detached MTA owns the subscriptions, reads, writes and teardown.
//! The public methods are for control/UI threads, not audio callbacks.

use std::collections::BTreeMap;

#[cfg(windows)]
mod native {
    use super::*;
    use crate::win32_raii::{Apartment, OwnedHandle, take_string};
    use moiren_engine::threads::{ThreadClass, register_thread};
    use std::{
        collections::VecDeque,
        io,
        sync::{Arc, Mutex, mpsc},
        thread::{self, Thread},
        time::{Duration, Instant},
    };
    use windows::{
        Win32::{
            Foundation::{E_FAIL, S_FALSE, S_OK, WAIT_TIMEOUT},
            Media::Audio::{
                AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING,
                AudioSessionStateActive as ACTIVE, AudioSessionStateExpired as EXPIRED,
                AudioSessionStateInactive as INACTIVE, DEVICE_STATE_ACTIVE, IAudioSessionControl,
                IAudioSessionControl2, IAudioSessionManager2, IAudioSessionNotification,
                IAudioSessionNotification_Impl, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
                ISimpleAudioVolume, MMDeviceEnumerator, eRender,
            },
            System::{
                Com::{CLSCTX_ALL, CoCreateInstance},
                Threading::{
                    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
                },
            },
        },
        core::{
            AgileReference, Error, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Ref, Result,
            implement,
        },
    };

    const REFRESH: Duration = Duration::from_millis(250);
    const MAX_PENDING_WRITES: usize = 64;
    // AUDCLNT_SUCCESS(0x00d) from audioclient.h, missing from the Rust bindings.
    const AUDCLNT_S_NO_SINGLE_PROCESS: HRESULT = HRESULT(0x0889_000d);
    type Sessions = BTreeMap<String, EndpointSessions>;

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
            self.mailbox.lock().unwrap().replace_targets(endpoints);
            self.worker.unpark();
        }

        /// Returns the latest immutable readback, not an optimistic volume update.
        pub fn snapshot(&self) -> Arc<BTreeMap<String, EndpointSessions>> {
            self.mailbox.lock().unwrap().snapshot.clone()
        }

        /// Enqueues a scalar in `0..=1` for the complete row from the given generation.
        /// `true` reports queue admission only; Core Audio readback reports application.
        pub fn set_volume(
            &self,
            endpoint: String,
            generation: u64,
            mut instances: Vec<String>,
            volume: f32,
        ) -> bool {
            if !valid_scalar(volume) {
                return false;
            }
            instances.sort_unstable();
            let enqueued = self
                .mailbox
                .lock()
                .unwrap()
                .enqueue(endpoint, generation, instances, volume);
            if enqueued {
                self.worker.unpark();
            }
            enqueued
        }
    }

    impl Drop for SessionMixer {
        fn drop(&mut self) {
            self.mailbox.lock().unwrap().stopped = true;
            self.worker.unpark();
        }
    }

    #[derive(Default)]
    struct Mailbox {
        targets: Targets,
        snapshot: Arc<Sessions>,
        writes: VecDeque<Write>,
        stopped: bool,
    }

    impl Mailbox {
        fn replace_targets(&mut self, endpoints: Vec<(String, [u64; 3])>) {
            let previous = self.targets.replace(endpoints);
            let admitted = &self.targets.admitted;
            let unchanged = |id: &String| admitted.get(id) == previous.get(id);
            if self.snapshot.keys().any(|id| !unchanged(id)) {
                Arc::make_mut(&mut self.snapshot).retain(|id, _| unchanged(id));
            }
            self.writes
                .retain(|write| admitted.get(&write.endpoint) == Some(&write.admission));
        }

        fn enqueue(
            &mut self,
            endpoint: String,
            generation: u64,
            instances: Vec<String>,
            volume: f32,
        ) -> bool {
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
                volume,
            });
            true
        }

        fn is_current(&self, write: &Write) -> bool {
            !self.stopped && self.targets.admitted.get(&write.endpoint) == Some(&write.admission)
        }
    }

    struct Write {
        endpoint: String,
        admission: Admission,
        generation: u64,
        instances: Vec<String>,
        volume: f32,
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
                    instances: instance.clone(),
                    active: true,
                    volume: Some(0.6),
                    mixed: false,
                    muted: false,
                }],
                error: None,
                write_error: None,
            },
        )]));
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), 0.2));
        let dequeued = mailbox.writes.pop_front().unwrap();
        assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), 0.3));
        mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
        assert!(mailbox.is_current(&dequeued));
        assert_eq!(mailbox.writes.len(), 1);
        let held = mailbox.snapshot.clone();

        mailbox.replace_targets(vec![(id.clone(), [1, 2, 4])]);
        assert!(mailbox.writes.is_empty());
        assert!(mailbox.snapshot.is_empty());
        assert_eq!(held[&id].native_identity, [1, 2, 3]);
        assert!(!mailbox.is_current(&dequeued));
        assert!(!mailbox.enqueue(id.clone(), 5, instance, 0.7));
        mailbox.replace_targets(vec![(id, [1, 2, 3])]);
        assert!(!mailbox.is_current(&dequeued));
    }

    fn run(mailbox: &Mutex<Mailbox>) {
        let mut endpoints = BTreeMap::<String, Endpoint>::new();
        let mut generation = 0;
        let mut next_poll = Instant::now();
        loop {
            let (targets, write) = {
                let mut state = mailbox.lock().unwrap();
                if state.stopped {
                    return;
                }
                (state.targets.admitted.clone(), state.writes.pop_front())
            };
            endpoints.retain(|id, entry| targets.get(id) == Some(&entry.admission));
            let poll = Instant::now() >= next_poll;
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
                if *state.snapshot != current {
                    state.snapshot = Arc::new(current);
                }
            }
            if write.is_none() {
                thread::park_timeout(next_poll.saturating_duration_since(Instant::now()));
            }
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
                Ok(rows) => {
                    if self.state.error.take().is_some() || !self.state.same_membership(&rows) {
                        self.state.generation = bump(generation);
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
                subscription.set_volume(&write.instances, write.volume, || {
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

        fn observe(&mut self) -> std::result::Result<Vec<ApplicationSession>, String> {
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

        fn set_volume(
            &self,
            ids: &[String],
            volume: f32,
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
                // null requests no event context and does not modify session mute.
                call("ISimpleAudioVolume::SetMasterVolume", unsafe {
                    target.SetMasterVolume(volume, std::ptr::null())
                })?;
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
        application: Option<String>,
        name: Option<String>,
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
            application: None,
            name: None,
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

        fn observe(&mut self) -> std::result::Result<Option<ObservedSession<'_>>, String> {
            let Some(active) = self.live()? else {
                return Ok(None);
            };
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
                            if self.application.is_none() && active {
                                self.application = process_path(pid);
                            }
                            if self.application.is_some() {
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
                if kind != SessionRowKind::Application {
                    self.application = None;
                }
                if self.kind != kind || self.name.is_none() {
                    self.name = self
                        .application
                        .as_ref()
                        .and_then(|path| path.rsplit(['\\', '/']).next().map(str::to_owned))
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
                    application: self.application.as_deref(),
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

    fn process_path(pid: u32) -> Option<String> {
        // SAFETY: The handle is owned through the query; the supplied UTF-16 buffer
        // has `length` writable elements and is read only through the returned length.
        unsafe {
            let handle = OwnedHandle(
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
                .ok()?,
            );
            let mut path = vec![0u16; 32768];
            let mut length = path.len() as u32;
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut length,
            )
            .ok()?;
            if length == 0 || WaitForSingleObject(handle.0, 0) != WAIT_TIMEOUT {
                return None;
            }
            String::from_utf16(path.get(..length as usize)?).ok()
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

#[derive(Debug, Clone, PartialEq)]
pub struct ApplicationSession {
    /// UI key scoped to this endpoint. Do not persist it.
    pub key: String,
    pub kind: SessionRowKind,
    pub name: Option<String>,
    /// Sorted Core Audio session instance identifiers, not process IDs.
    pub instances: Vec<String>,
    /// At least one instance was observed active.
    pub active: bool,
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

struct ObservedSession<'a> {
    kind: SessionRowKind,
    application: Option<&'a str>,
    name: Option<&'a str>,
    active: bool,
    volume: Option<f32>,
    mute: Option<bool>,
}

fn group_sessions(sessions: BTreeMap<&str, ObservedSession<'_>>) -> Vec<ApplicationSession> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (instance, session) in sessions {
        let key = match (session.kind, session.application) {
            (SessionRowKind::Application, Some(path)) => format!("application:{path}"),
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
                instances: sessions.iter().map(|(id, _)| (*id).to_owned()).collect(),
                active: sessions.iter().any(|(_, session)| session.active),
                volume: if complete && !mixed { first } else { None },
                mixed,
                muted: sessions
                    .iter()
                    .all(|(_, session)| session.mute == Some(true)),
            }
        })
        .collect()
}

fn valid_scalar(volume: f32) -> bool {
    (0.0..=1.0).contains(&volume)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Admission {
    token: [u64; 3],
    serial: u64,
}

#[derive(Default)]
struct Targets {
    admitted: BTreeMap<String, Admission>,
    serial: u64,
}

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
            application,
            name: Some("Player"),
            active,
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
