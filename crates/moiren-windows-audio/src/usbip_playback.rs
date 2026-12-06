//! Windows UAC2 playback imports owned by Moiren. USB/IP commands and PnP
//! discovery run off the graph thread. A Windows endpoint can outlive any
//! particular Engine binding, but each binding has its own bounded carrier.
mod cli;
mod endpoint;
mod identity;
mod pcm;
#[cfg(test)]
mod tests;

use crate::{
    NATIVE_SAMPLE_RATE,
    vad::WindowsVadProvider,
    virtual_owner::{
        PreparedVirtualMicrophone, PreparedVirtualPlayback, VirtualBoundaryProvider,
        VirtualBoundaryRequest,
    },
};
use moiren_engine::{
    host::{BackendError, CancellationToken},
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
    #[error("USB/IP playback enumeration failed: {0}")]
    Enumeration(String),
    #[error("no active render endpoint matched the USB/IP import before the deadline")]
    EndpointTimeout,
    #[error("more than one active render endpoint matched the USB/IP import")]
    AmbiguousEndpoint,
    #[error("Windows selected the USB/IP endpoint as its {role} default render endpoint")]
    DefaultRenderEndpoint { role: &'static str },
    #[error("the USB/IP render endpoint is no longer active")]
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
            Self::DefaultRenderEndpoint { .. } => PlaybackProblem::WindowsDefault,
            Self::EndpointLost => PlaybackProblem::DeviceLost,
            _ => PlaybackProblem::AttachFailed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackProblem {
    MissingUsbip,
    WindowsDefault,
    DeviceLost,
    AttachFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackDefinition {
    pub id: VirtualEndpointId,
    pub name: String,
    pub channels: u16,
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
    Failed(PlaybackProblem),
    Absent,
}

struct Record {
    definition: PlaybackDefinition,
    generation: u64,
    streams: Arc<Streams>,
    attachment: Attachment,
}

enum Attachment {
    Creating(Receiver<Result<Attached, PlaybackError>>),
    Removing(Receiver<Result<Attached, PlaybackError>>),
    Present(Attached),
    Failed(PlaybackProblem),
    Absent,
}

#[derive(Default)]
pub struct PlaybackProvider {
    records: Mutex<BTreeMap<VirtualEndpointId, Record>>,
    sequence: AtomicU64,
    admission: Arc<AtomicU64>,
    next_presence_poll: Mutex<Option<Instant>>,
    microphone: Option<Arc<WindowsVadProvider>>,
}

impl PlaybackProvider {
    pub fn new(microphone: Option<Arc<WindowsVadProvider>>) -> Self {
        Self {
            microphone,
            ..Self::default()
        }
    }

    // Called by the service pump: the ticket is the entire gate authority.
    pub fn authorize(&self, enabled: bool) -> u64 {
        let ticket = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        self.admission
            .store(if enabled { ticket } else { 0 }, Ordering::Release);
        ticket
    }

    pub fn is_admitted(&self, ticket: u64) -> bool {
        ticket != 0 && self.admission.load(Ordering::Acquire) == ticket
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
                    Attachment::Creating(_) | Attachment::Removing(_)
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
            },
        );
    }

    pub fn owns(&self, id: VirtualEndpointId) -> bool {
        self.records().contains_key(&id)
    }

    pub fn set_gate(&self, id: VirtualEndpointId, generation: u64, ticket: u64) {
        if let Some(record) = self.records().get(&id)
            && record.generation == generation
            && matches!(record.attachment, Attachment::Present(_))
            && (ticket == 0 || self.admission.load(Ordering::Acquire) == ticket)
        {
            record.streams.set_gate(ticket);
        }
    }

    pub fn remove(&self, id: VirtualEndpointId, generation: u64) {
        let retired = {
            let mut records = self.records();
            let Some(record) = records.get_mut(&id).filter(|r| r.generation == generation) else {
                return;
            };
            record.streams.retire();
            match std::mem::replace(&mut record.attachment, Attachment::Absent) {
                Attachment::Creating(rx) | Attachment::Removing(rx) => {
                    record.attachment = Attachment::Removing(rx);
                    Attachment::Absent
                }
                other => other,
            }
        };
        drop(retired);
    }

    pub fn shutdown(&self) {
        self.authorize(false);
        let records = std::mem::take(&mut *self.records());
        for record in records.values() {
            record.streams.retire();
        }
        for record in records.into_values() {
            if let Attachment::Creating(rx) | Attachment::Removing(rx) = record.attachment {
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
        for record in records.values_mut() {
            if let Attachment::Removing(rx) = &record.attachment {
                match rx.try_recv() {
                    Ok(result) => {
                        cleanup.extend(result.ok().map(Attachment::Present));
                        record.attachment = Attachment::Absent;
                    }
                    Err(TryRecvError::Disconnected) => record.attachment = Attachment::Absent,
                    Err(TryRecvError::Empty) => {}
                }
            } else if let Attachment::Creating(rx) = &record.attachment {
                match rx.try_recv() {
                    Ok(Ok(attachment)) => record.attachment = Attachment::Present(attachment),
                    Ok(Err(error)) => record.attachment = failed(&record.definition, error),
                    Err(TryRecvError::Disconnected) => {
                        record.attachment = failed(&record.definition, PlaybackError::WorkerExited)
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if check_presence && let Attachment::Present(attachment) = &record.attachment {
                checks.push((
                    record.definition.id,
                    record.generation,
                    attachment.endpoint_id.clone(),
                ));
            }
        }
        drop(records);
        for (id, generation, endpoint) in checks {
            let error = match endpoint::is_active(&endpoint) {
                Ok(true) => continue,
                Ok(false) => PlaybackError::EndpointLost,
                Err(error) => error,
            };
            if let Some(record) = self.records().get_mut(&id).filter(|r| {
                r.generation == generation && matches!(r.attachment, Attachment::Present(_))
            }) {
                record.streams.retire();
                let failure = failed(&record.definition, error);
                cleanup.push(std::mem::replace(&mut record.attachment, failure));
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
                    Attachment::Removing(_) => PlaybackState::Removing,
                    Attachment::Present(attachment) => PlaybackState::Present {
                        endpoint_id: attachment.endpoint_id.clone(),
                        name: attachment.name.clone(),
                        gate_open: record.streams.gate_open(),
                    },
                    Attachment::Failed(problem) => PlaybackState::Failed(*problem),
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
    Attachment::Failed(error.problem())
}

impl VirtualBoundaryProvider for PlaybackProvider {
    fn prepare_playback(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualPlayback, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let streams = self
            .records()
            .get(&request.endpoint_id)
            .filter(|r| {
                matches!(r.attachment, Attachment::Present(_))
                    && usize::from(r.definition.channels) == request.channels
            })
            .map(|r| r.streams.clone())
            .ok_or_else(|| {
                BackendError::ResourceUnavailable("USB/IP render endpoint is not present".into())
            })?;
        if !(8_000..=384_000).contains(&request.engine_sample_rate)
            || !(1..=4096).contains(&request.max_block_frames)
        {
            return Err(BackendError::Unsupported(
                "invalid USB/IP graph boundary format".into(),
            ));
        }
        let transfer = (request.max_block_frames as u64 * u64::from(NATIVE_SAMPLE_RATE) * 1000)
            .div_ceil(u64::from(request.engine_sample_rate) * 998) as usize
            + 32;
        // Bounded headroom for burst delivery; sizing is not a physical-latency claim.
        streams.prepare(transfer + 960, request.audio_byte_budget)
    }

    fn prepare_microphone(
        &self,
        request: VirtualBoundaryRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedVirtualMicrophone, BackendError> {
        self.microphone
            .as_ref()
            .ok_or_else(|| {
                BackendError::ResourceUnavailable(
                    "Moiren virtual microphone driver unavailable".into(),
                )
            })?
            .prepare_microphone(request, cancel)
    }
}

fn render_config(serial: String, name: &str, channels: u16) -> Uac2Config {
    Uac2Config {
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        bcd_device: 0x0100,
        manufacturer: "Moiren".into(),
        product: name.into(),
        serial,
        sample_rate: NATIVE_SAMPLE_RATE,
        playback_channels: channels,
        capture_channels: 0,
        playback_name: Some(name.into()),
        capture_name: None,
        capture_connector: false,
    }
}

struct Attached {
    _import: Import,
    endpoint_id: String,
    name: Option<String>,
}

impl Attached {
    fn start(
        definition: &PlaybackDefinition,
        streams: Arc<Streams>,
    ) -> Result<Self, PlaybackError> {
        let cli = Usbip::installed().ok_or(PlaybackError::UsbipNotInstalled)?;
        let serial = identity::serial(definition.id);
        let device = Uac2Device::new(
            render_config(serial.clone(), &definition.name, definition.channels),
            streams.clone(),
        )
        .map_err(PlaybackError::Descriptor)?;
        let server =
            Server::start(0, Arc::new(MonotonicClock::new())).map_err(PlaybackError::Server)?;
        server.add(BUS_ID, Arc::new(device));
        let mut import = Import {
            location: format!("usbip://127.0.0.1:{}/{BUS_ID}", server.port()),
            server,
            cli,
            serial,
            port: None,
        };
        if streams.is_retired() {
            return Err(PlaybackError::Cancelled);
        }
        let port = import.cli.attach(import.server.port(), &import.serial)?;
        import.port = Some(port);
        if import.find_owned_port()? != Some(port) {
            return Err(PlaybackError::UnverifiedAttach(port));
        }
        let (endpoint_id, name) = endpoint::resolve(&import.serial, port, streams)?;
        if import.find_owned_port()? != Some(port) {
            return Err(PlaybackError::UnverifiedAttach(port));
        }
        Ok(Self {
            _import: import,
            endpoint_id,
            name,
        })
    }
}

struct Import {
    server: Server,
    cli: Usbip,
    location: String,
    serial: String,
    port: Option<u16>,
}

impl Import {
    fn find_owned_port(&self) -> Result<Option<u16>, PlaybackError> {
        self.cli
            .find_owned_port(&self.location, &self.serial, self.port)
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        // A timed-out CLI may still have committed the import. Only detach
        // when the live port, loopback URL and serial identify this device.
        match self.find_owned_port() {
            Ok(Some(port)) => {
                if let Err(error) = self.cli.detach(port) {
                    log::warn!(target: LOG_TARGET, "USB/IP detach failed: {error}");
                }
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!(target: LOG_TARGET, "USB/IP detach verification failed: {error}")
            }
        }
        self.server.remove(BUS_ID);
    }
}
