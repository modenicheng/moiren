//! Windows UAC2 devices owned by Moiren. USB/IP commands and PnP discovery
//! run off the graph thread. Devices can outlive graph bindings; each binding
//! has its own bounded audio carrier.
mod cli;
mod endpoint;
mod identity;
mod naming;
mod pcm;
#[cfg(test)]
mod tests;

use crate::{
    NATIVE_SAMPLE_RATE,
    virtual_owner::{
        PreparedVirtualMicrophone, PreparedVirtualPlayback, VirtualBoundaryProvider,
        VirtualBoundaryRequest,
    },
};
use moiren_engine::{
    host::{BackendError, CancellationToken, UnavailableKind, UnsupportedKind},
    node::VirtualEndpointId,
};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use thiserror::Error;
use usbip_audio::{
    MonotonicClock, Server,
    uac2::{Uac2Config, Uac2Device},
};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, EDataFlow, eCapture, eRender,
};

use cli::Usbip;
use identity::{PRODUCT_ID, VENDOR_ID};
use pcm::Streams;

const BUS_ID: &str = "1-1";
const LOG_TARGET: &str = "moiren::audio::usbip_playback";
const PRESENCE_POLL: Duration = Duration::from_millis(500);

#[derive(Debug, Error)]
enum PlaybackError {
    #[error("could not locate the installed usbip.exe")]
    UsbipNotInstalled,
    #[error("USB/IP endpoint creation was cancelled")]
    Cancelled,
    #[error("invalid USB/IP UAC2 descriptor: {0}")]
    Descriptor(String),
    #[error("could not start the loopback USB/IP server: {0}")]
    Server(#[source] io::Error),
    #[error("usbip {operation}: {detail}")]
    UsbipCommand {
        operation: &'static str,
        detail: String,
    },
    #[error("usbip attach returned an invalid VHCI port: {0:?}")]
    AttachOutput(String),
    #[error("VHCI port {0} could not be verified as this instance's import")]
    UnverifiedAttach(u16),
    #[error("USB/IP audio enumeration failed: {0}")]
    Enumeration(String),
    #[error("Windows did not publish an audio device for the USB/IP import before the deadline")]
    EndpointTimeout,
    #[error("more than one Windows audio device matched the USB/IP import")]
    AmbiguousEndpoint,
    #[error("the USB/IP audio device is no longer attached")]
    EndpointLost,
    #[error("the USB/IP attach worker exited without a result")]
    WorkerExited,
    #[error("could not start the USB/IP attach worker: {0}")]
    WorkerStart(#[source] io::Error),
}

impl PlaybackError {
    fn problem(&self) -> PlaybackProblem {
        match self {
            Self::UsbipNotInstalled => PlaybackProblem::MissingUsbip,
            Self::EndpointLost => PlaybackProblem::DeviceLost,
            _ => PlaybackProblem::AttachFailed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackProblem {
    MissingUsbip,
    DeviceLost,
    AttachFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackDefinition {
    pub id: VirtualEndpointId,
    pub name: String,
    pub channels: u16,
    pub direction: Direction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Playback,
    Microphone,
}

impl Direction {
    fn flow(self) -> EDataFlow {
        match self {
            Self::Playback => eRender,
            Self::Microphone => eCapture,
        }
    }
}

pub struct PlaybackObservation {
    pub definition: PlaybackDefinition,
    /// Monotonic within this provider; not a native ACX/PDO stamp.
    pub generation: u64,
    pub state: PlaybackState,
}

pub enum PlaybackState {
    Creating,
    Removing,
    Present {
        endpoint_id: String,
        name: Option<String>,
        gate_open: bool,
    },
    WindowsDisabled,
    CheckingWindows,
    Failed(PlaybackProblem),
    Absent,
}

struct Record {
    definition: PlaybackDefinition,
    generation: u64,
    streams: Arc<Streams>,
    attachment: Attachment,
    /// Last failed in-place rename target, bounded so a rejected write is not
    /// retried on every control poll.
    rename_attempt: Option<(String, Instant)>,
}

enum Attachment {
    Creating(Receiver<Result<Attached, AttachFailure>>),
    CancelingCreate(Receiver<Result<Attached, AttachFailure>>),
    Removing(Import),
    Present(Attached),
    Failed(PlaybackProblem, Option<Import>),
    Absent,
}

#[derive(Default)]
pub struct PlaybackProvider {
    records: Mutex<BTreeMap<VirtualEndpointId, Record>>,
    sequence: AtomicU64,
    admission: Arc<AtomicU64>,
    next_presence_poll: Mutex<Option<Instant>>,
}

impl PlaybackProvider {
    // Called by the service pump: the ticket is the entire gate authority.
    pub fn authorize(&self, enabled: bool) -> u64 {
        let ticket = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        self.admission
            .store(if enabled { ticket } else { 0 }, Ordering::Release);
        ticket
    }

    fn records(&self) -> MutexGuard<'_, BTreeMap<VirtualEndpointId, Record>> {
        self.records.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Start at most one attachment at a time. A failure stays visible until
    /// the definition changes or the user disables and re-enables the device.
    pub fn create(&self, definition: PlaybackDefinition) {
        let mut records = self.records();
        if records
            .get(&definition.id)
            .is_some_and(|r| !matches!(r.attachment, Attachment::Absent))
            || records.values().any(|r| {
                matches!(
                    r.attachment,
                    Attachment::Creating(_) | Attachment::CancelingCreate(_)
                )
            })
        {
            return;
        }
        let generation = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let streams = Arc::new(Streams::new(definition.channels, self.admission.clone()));
        let worker_streams = streams.clone();
        let worker_definition = definition.clone();
        let (send, receive) = mpsc::channel();
        let attachment = match thread::Builder::new()
            .name("moiren-usbip-attach".into())
            .spawn(move || {
                if !worker_streams.is_retired() {
                    let result = Attached::start(&worker_definition, worker_streams);
                    let _ = send.send(result);
                }
            }) {
            Ok(_) => Attachment::Creating(receive),
            Err(error) => failed(&definition, PlaybackError::WorkerStart(error)),
        };
        records.insert(
            definition.id,
            Record {
                definition,
                generation,
                streams,
                attachment,
                rename_attempt: None,
            },
        );
    }

    pub fn set_gate(&self, id: VirtualEndpointId, generation: u64, ticket: u64) {
        if let Some(record) = self.records().get(&id)
            && record.generation == generation
            && matches!(&record.attachment, Attachment::Present(attachment)
                if ticket == 0 || attachment.windows_state == Some(DEVICE_STATE_ACTIVE))
            && (ticket == 0 || self.admission.load(Ordering::Acquire) == ticket)
        {
            record.streams.set_gate(ticket);
        }
    }

    pub fn remove(&self, id: VirtualEndpointId, generation: u64) {
        let mut records = self.records();
        let Some(record) = records.get_mut(&id).filter(|r| r.generation == generation) else {
            return;
        };
        record.streams.retire();
        record.attachment = match std::mem::replace(&mut record.attachment, Attachment::Absent) {
            Attachment::Creating(rx) | Attachment::CancelingCreate(rx) => {
                Attachment::CancelingCreate(rx)
            }
            Attachment::Present(device) => Attachment::Removing(device.import),
            Attachment::Removing(import) | Attachment::Failed(_, Some(import)) => {
                Attachment::Removing(import)
            }
            Attachment::Failed(_, None) | Attachment::Absent => Attachment::Absent,
        };
    }

    /// Renames a present endpoint in place through its persistent Windows
    /// property store. The device instance and its per-device settings stay.
    ///
    /// A rejected write is retried only after the target name changes or the
    /// cooldown expires, so a persistent access failure cannot spin the
    /// control poll.
    pub fn rename(&self, id: VirtualEndpointId, generation: u64, name: &str) -> Result<(), String> {
        const RETRY_AFTER: Duration = Duration::from_secs(5);
        let (endpoint_id, already_named) = {
            let records = self.records();
            let record = records
                .get(&id)
                .filter(|record| record.generation == generation)
                .ok_or_else(|| format!("export {id} has no live attachment generation"))?;
            if let Some((target, at)) = &record.rename_attempt
                && target == name
                && at.elapsed() < RETRY_AFTER
            {
                return Ok(());
            }
            let Attachment::Present(attachment) = &record.attachment else {
                return Err(format!("export {id} is not present in Windows"));
            };
            // Compare the Windows name, not the requested one: a re-attach
            // re-seeds it from the old device node even after a successful
            // rename, and a previous write may have failed.
            let already_named = attachment
                .name
                .as_deref()
                .is_some_and(|display| naming::display_name_matches(display, name));
            (attachment.endpoint_id.clone(), already_named)
        };
        if already_named {
            let mut records = self.records();
            if let Some(record) = records
                .get_mut(&id)
                .filter(|record| record.generation == generation)
            {
                record.definition.name = name.to_owned();
            }
            return Ok(());
        }
        match naming::set_endpoint_name(&endpoint_id, name) {
            Ok(display) => {
                let mut records = self.records();
                if let Some(record) = records
                    .get_mut(&id)
                    .filter(|record| record.generation == generation)
                    && let Attachment::Present(attachment) = &mut record.attachment
                    && attachment.endpoint_id == endpoint_id
                {
                    record.definition.name = name.to_owned();
                    attachment.name = Some(display);
                    record.rename_attempt = None;
                }
                Ok(())
            }
            Err(error) => {
                if let Some(record) = self
                    .records()
                    .get_mut(&id)
                    .filter(|record| record.generation == generation)
                {
                    record.rename_attempt = Some((name.to_owned(), Instant::now()));
                }
                Err(error)
            }
        }
    }

    pub fn shutdown(&self) {
        self.authorize(false);
        let records = std::mem::take(&mut *self.records());
        for record in records.values() {
            record.streams.retire();
        }
        for record in records.into_values() {
            if let Attachment::Creating(rx) | Attachment::CancelingCreate(rx) = record.attachment {
                let _ = rx.recv_timeout(Duration::from_secs(20));
            }
        }
    }

    pub fn observations(&self) -> Vec<PlaybackObservation> {
        let now = Instant::now();
        let check_presence = {
            let mut next = self
                .next_presence_poll
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let due = next.is_none_or(|when| when <= now);
            if due {
                *next = Some(now + PRESENCE_POLL);
            }
            due
        };
        let mut records = self.records();
        // No PCM callback takes this registry lock. Keep native IO outside it
        // so Engine boundary workers can prepare even when Windows is slow.
        let mut cleanup = Vec::new();
        let mut checks = Vec::new();
        let mut removals = Vec::new();
        for record in records.values_mut() {
            if let Attachment::CancelingCreate(rx) = &record.attachment {
                match rx.try_recv() {
                    Ok(Ok(device)) => record.attachment = Attachment::Removing(device.import),
                    Ok(Err(AttachFailure {
                        import: Some(import),
                        ..
                    })) => {
                        record.attachment = Attachment::Removing(*import);
                    }
                    Ok(Err(_)) | Err(TryRecvError::Disconnected) => {
                        record.attachment = Attachment::Absent;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            } else if let Attachment::Creating(rx) = &record.attachment {
                match rx.try_recv() {
                    Ok(Ok(attachment)) => record.attachment = Attachment::Present(attachment),
                    Ok(Err(AttachFailure { error, import })) => {
                        record.attachment = failed(&record.definition, error);
                        if let Attachment::Failed(_, retained) = &mut record.attachment {
                            *retained = import.map(|import| *import);
                        }
                    }
                    Err(TryRecvError::Disconnected) => {
                        record.attachment = failed(&record.definition, PlaybackError::WorkerExited)
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if check_presence {
                match &record.attachment {
                    Attachment::Present(device) => checks.push((
                        record.definition.id,
                        record.generation,
                        device.endpoint_id.clone(),
                        device.import.key.clone(),
                        record.definition.direction,
                    )),
                    Attachment::Removing(import) => {
                        removals.push((record.definition.id, record.generation, import.key.clone()))
                    }
                    _ => {}
                }
            }
        }
        drop(records);
        for (id, generation, key) in removals {
            if key.detach_and_confirm()
                && let Some(record) = self.records().get_mut(&id)
                && record.generation == generation
                && matches!(record.attachment, Attachment::Removing(_))
            {
                cleanup.push(std::mem::replace(
                    &mut record.attachment,
                    Attachment::Absent,
                ));
            }
        }
        for (id, generation, endpoint, key, direction) in checks {
            let mut state = endpoint::state(&endpoint).ok().flatten();
            let mut replacement = None;
            let lost = if matches!(state, Some(DEVICE_STATE_ACTIVE | DEVICE_STATE_DISABLED)) {
                false
            } else {
                match key.find_owned_port() {
                    Ok(None) => true,
                    Ok(Some(port)) => {
                        if let Ok(Some((id, name, observed))) =
                            endpoint::rediscover(&key.serial, port, direction.flow())
                        {
                            state = Some(observed);
                            replacement = Some((id, name));
                        }
                        false
                    }
                    Err(_) => false,
                }
            };
            if let Some(record) = self.records().get_mut(&id)
                && record.generation == generation
                && let Attachment::Present(attachment) = &mut record.attachment
            {
                if lost {
                    record.streams.retire();
                    let failure = failed(&record.definition, PlaybackError::EndpointLost);
                    cleanup.push(std::mem::replace(&mut record.attachment, failure));
                } else {
                    // Disabled endpoints and failed queries do not imply detach.
                    attachment.windows_state = state;
                    if let Some((endpoint_id, name)) = replacement {
                        if attachment.endpoint_id != endpoint_id {
                            record.streams.set_gate(0);
                            record.generation = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
                        }
                        attachment.endpoint_id = endpoint_id;
                        attachment.name = name;
                    }
                    if state != Some(DEVICE_STATE_ACTIVE) {
                        record.streams.set_gate(0);
                    }
                }
            }
        }
        drop(cleanup);
        let mut records = self.records();
        let observations = records
            .values()
            .map(|record| PlaybackObservation {
                definition: record.definition.clone(),
                generation: record.generation,
                state: match &record.attachment {
                    Attachment::Creating(_) => PlaybackState::Creating,
                    Attachment::Removing(_) | Attachment::CancelingCreate(_) => {
                        PlaybackState::Removing
                    }
                    Attachment::Present(attachment) => match attachment.windows_state {
                        Some(DEVICE_STATE_ACTIVE) => PlaybackState::Present {
                            endpoint_id: attachment.endpoint_id.clone(),
                            name: attachment.name.clone(),
                            gate_open: record.streams.gate_open(),
                        },
                        Some(DEVICE_STATE_DISABLED) => PlaybackState::WindowsDisabled,
                        _ => PlaybackState::CheckingWindows,
                    },
                    Attachment::Failed(problem, _) => PlaybackState::Failed(*problem),
                    Attachment::Absent => PlaybackState::Absent,
                },
            })
            .collect();
        records.retain(|_, r| !matches!(r.attachment, Attachment::Absent));
        observations
    }
}

fn failed(definition: &PlaybackDefinition, error: PlaybackError) -> Attachment {
    log::warn!(target: LOG_TARGET, "USB/IP playback {} ({:?}) unavailable: {error}", definition.id, definition.name);
    Attachment::Failed(error.problem(), None)
}

impl PlaybackProvider {
    fn prepare_streams(
        &self,
        request: &VirtualBoundaryRequest,
        direction: Direction,
        cancel: &CancellationToken,
    ) -> Result<(Arc<Streams>, usize), BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let streams = self
            .records()
            .get(&request.endpoint_id)
            .filter(|r| {
                matches!(r.attachment, Attachment::Present(_))
                    && r.definition.direction == direction
                    && usize::from(r.definition.channels) == request.channels
            })
            .map(|r| r.streams.clone())
            .ok_or_else(|| BackendError::ResourceUnavailable {
                kind: UnavailableKind::NotPresent,
                detail: "USB/IP audio device is not present".into(),
            })?;
        if !(8_000..=384_000).contains(&request.engine_sample_rate)
            || !(1..=4096).contains(&request.max_block_frames)
        {
            return Err(BackendError::Unsupported {
                kind: UnsupportedKind::InvalidRequest,
                detail: "invalid USB/IP graph boundary format".into(),
            });
        }
        let transfer = (request.max_block_frames as u64 * u64::from(NATIVE_SAMPLE_RATE) * 1000)
            .div_ceil(u64::from(request.engine_sample_rate) * 998) as usize
            + 32;
        // Bounded headroom for burst delivery; sizing is not a physical-latency claim.
        Ok((streams, transfer + 960))
    }
}

impl VirtualBoundaryProvider for PlaybackProvider {
    fn prepare_playback(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualPlayback, BackendError> {
        let (streams, frames) = self.prepare_streams(&request, Direction::Playback, cancel)?;
        streams.prepare(frames, request.audio_byte_budget)
    }

    fn prepare_microphone(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualMicrophone, BackendError> {
        let (streams, frames) = self.prepare_streams(&request, Direction::Microphone, cancel)?;
        streams.prepare_microphone(frames, request.audio_byte_budget)
    }
}

fn device_config(serial: String, name: &str, channels: u16, direction: Direction) -> Uac2Config {
    let playback = direction == Direction::Playback;
    Uac2Config {
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        bcd_device: 0x0100,
        manufacturer: "Moiren".into(),
        product: name.into(),
        serial,
        sample_rate: NATIVE_SAMPLE_RATE,
        playback_channels: if playback { channels } else { 0 },
        capture_channels: if playback { 0 } else { channels },
        playback_name: playback.then(|| name.into()),
        capture_name: (!playback).then(|| name.into()),
        capture_connector: false,
    }
}

struct Attached {
    import: Import,
    endpoint_id: String,
    name: Option<String>,
    windows_state: Option<DEVICE_STATE>,
}

struct AttachFailure {
    error: PlaybackError,
    // A failed or timed-out command may still have allocated a port. Keep
    // this import until its absence is confirmed, even if Windows has no device ID.
    import: Option<Box<Import>>,
}

impl From<PlaybackError> for AttachFailure {
    fn from(error: PlaybackError) -> Self {
        Self {
            error,
            import: None,
        }
    }
}

impl Attached {
    fn start(
        definition: &PlaybackDefinition,
        streams: Arc<Streams>,
    ) -> Result<Self, AttachFailure> {
        let cli = Usbip::installed().ok_or(PlaybackError::UsbipNotInstalled)?;
        let serial = identity::serial(definition.id);
        let device = Uac2Device::new(
            device_config(
                serial.clone(),
                &definition.name,
                definition.channels,
                definition.direction,
            ),
            streams.clone(),
        )
        .map_err(PlaybackError::Descriptor)?;
        let server =
            Server::start(0, Arc::new(MonotonicClock::new())).map_err(PlaybackError::Server)?;
        // Control side: the device timing panel samples these counters through
        // the boundary probe, so transport lateness is readable next to the
        // graph's own XRUNs.
        streams.attach_transport(server.stats_handle());
        server.add(BUS_ID, Arc::new(device));
        let mut import = Import {
            key: ImportKey {
                location: format!("usbip://127.0.0.1:{}/{BUS_ID}", server.port()),
                cli,
                serial,
                port: None,
            },
            server,
        };
        if streams.is_retired() {
            return Err(PlaybackError::Cancelled.into());
        }
        let result = (|| {
            let port = import
                .key
                .cli
                .attach(import.server.port(), &import.key.serial)?;
            import.key.port = Some(port);
            if import.key.find_owned_port()? != Some(port) {
                return Err(PlaybackError::UnverifiedAttach(port));
            }
            let endpoint = endpoint::resolve(
                &import.key.serial,
                port,
                definition.direction.flow(),
                streams,
            )?;
            if import.key.find_owned_port()? != Some(port) {
                return Err(PlaybackError::UnverifiedAttach(port));
            }
            Ok(endpoint)
        })();
        match result {
            Ok((endpoint_id, name, windows_state)) => {
                // A re-attached port reuses Windows' old endpoint instance, so
                // the product string alone cannot rename it. Apply the desired
                // name now; a failure keeps audio and reports the old name.
                let name = match naming::set_endpoint_name(&endpoint_id, &definition.name) {
                    Ok(display) => Some(display),
                    Err(error) => {
                        log::warn!(
                            target: LOG_TARGET,
                            "could not set the Windows endpoint name for {}: {error}",
                            definition.id
                        );
                        name
                    }
                };
                Ok(Self {
                    import,
                    endpoint_id,
                    name,
                    windows_state: Some(windows_state),
                })
            }
            Err(error) => Err(AttachFailure {
                error,
                import: Some(Box::new(import)),
            }),
        }
    }
}

struct Import {
    server: Server,
    key: ImportKey,
}

#[derive(Clone)]
struct ImportKey {
    cli: Usbip,
    location: String,
    serial: String,
    port: Option<u16>,
}

impl ImportKey {
    fn find_owned_port(&self) -> Result<Option<u16>, PlaybackError> {
        self.cli
            .find_owned_port(&self.location, &self.serial, self.port)
    }

    fn detach_and_confirm(&self) -> bool {
        match self.find_owned_port() {
            Ok(None) => true,
            Ok(Some(port)) => {
                if let Err(error) = self.cli.detach(port) {
                    log::debug!(target: LOG_TARGET, "USB/IP detach pending: {error}");
                }
                matches!(self.find_owned_port(), Ok(None))
            }
            Err(error) => {
                log::debug!(target: LOG_TARGET, "USB/IP detach verification pending: {error}");
                false
            }
        }
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        // A timed-out attach may still have committed. Detach only a matching import.
        self.key.detach_and_confirm();
        self.server.remove(BUS_ID);
    }
}
