//! Session-scoped USB/IP render sink. Start, observation and drop belong to
//! a service control worker. The transport's playback callback is separate
//! from the engine and never publishes, queues or retains PCM for Moiren.
//!
//! Requires an existing usbip-win2 installation. The UAC2 product name is
//! `Moiren Silent Endpoint`; use the live [`SilentEndpoint::endpoint_id`] to
//! exclude it from physical-output selection. The serial is per attachment
//! and the VID/PID are experimental. No persistent imports are requested.
//!
//! Automatic attachment is disabled unless a debug build is launched with
//! `MOIREN_EXPERIMENTAL_USBIP_SILENT_ENDPOINT=1`. Windows can promote a new
//! UAC2 endpoint to a system default before the first MMDevice observation.
//!
//! In debug builds, `MOIREN_SILENT_ENDPOINT_DIAGNOSTICS=1` enables aggregate
//! PCM diagnostics. Without opt-in, `diagnostics().pcm` is `None`.
//! `MOIREN_SILENT_ENDPOINT_96K=1` selects a fixed 96 kHz USB clock in debug
//! builds only. The default is 48 kHz; process capture is unchanged.

mod cli;
mod endpoint;
mod identity;
mod sink;
#[cfg(test)]
mod tests;

use std::{io, sync::Arc};

use thiserror::Error;
use usbip_audio::{
    MonotonicClock, Server,
    uac2::{Uac2Config, Uac2Device, Uac2Streams},
};
use windows::core::GUID;

use cli::Usbip;
use identity::{PRODUCT_ID, VENDOR_ID};
use sink::{CHANNELS, Discard};

pub use sink::SilentPcmDiagnostics;

const BUS_ID: &str = "1-1";
const LOG_TARGET: &str = "moiren::audio::silent_endpoint";

/// Stable USB product name for catalog filtering when no live ID is available.
pub const PRODUCT_NAME: &str = "Moiren Silent Endpoint";

#[derive(Debug, Error)]
pub enum SilentEndpointError {
    #[error(
        "USB/IP silent routing is experimental: Windows can select a newly attached USB audio device as a system default"
    )]
    ExperimentalAttachmentDisabled,
    #[error("could not locate installed usbip.exe")]
    UsbipNotInstalled,
    #[error("could not generate a USB serial: {0}")]
    Serial(#[source] windows::core::Error),
    #[error("invalid silent-endpoint UAC2 descriptor: {0}")]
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
    #[error("VHCI port {0} could not be verified as this session's import")]
    UnverifiedAttach(u16),
    #[error("silent endpoint enumeration failed: {0}")]
    Enumeration(String),
    #[error("no matching active silent render endpoint appeared before the deadline")]
    EndpointTimeout,
    #[error("more than one active render endpoint matched the attached USB device")]
    AmbiguousEndpoint,
    #[error("Windows selected the silent endpoint as its {role} default render endpoint")]
    DefaultRenderEndpoint { role: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilentEndpointDiagnostics {
    pub usbip_server_port: u16,
    pub vhci_port: u16,
    pub sample_rate: u32,
    pub pcm: Option<SilentPcmDiagnostics>,
}

pub struct SilentEndpoint {
    _import: Import,
    id: String,
    sink: Arc<Discard>,
    usbip_server_port: u16,
    vhci_port: u16,
    sample_rate: u32,
}

impl SilentEndpoint {
    /// Start one loopback server, attach its device, and resolve the active
    /// render endpoint back to the verified USB/IP import.
    pub fn start() -> Result<Self, SilentEndpointError> {
        if !experimental_attach_enabled(
            std::env::var_os("MOIREN_EXPERIMENTAL_USBIP_SILENT_ENDPOINT").as_deref(),
        ) {
            return Err(SilentEndpointError::ExperimentalAttachmentDisabled);
        }
        let cli = Usbip::installed().ok_or(SilentEndpointError::UsbipNotInstalled)?;
        // usbip-win2 v0.9.8.1 allows at most 15 alphanumeric characters.
        let guid = GUID::new().map_err(SilentEndpointError::Serial)?.to_u128();
        let serial = format!("M{:014X}", guid & 0x00ff_ffff_ffff_ffff);
        let gather_pcm = cfg!(debug_assertions)
            && std::env::var_os("MOIREN_SILENT_ENDPOINT_DIAGNOSTICS").is_some_and(|v| v == "1");
        let sink = Arc::new(Discard::new(gather_pcm));
        let use_96k = cfg!(debug_assertions)
            && std::env::var_os("MOIREN_SILENT_ENDPOINT_96K").is_some_and(|v| v == "1");
        let config = render_config(serial.clone(), use_96k);
        let sample_rate = config.sample_rate;
        let device =
            Uac2Device::new(config, sink.clone()).map_err(SilentEndpointError::Descriptor)?;
        let server = Server::start(0, Arc::new(MonotonicClock::new()))
            .map_err(SilentEndpointError::Server)?;
        server.add(BUS_ID, Arc::new(device));
        let mut import = Import {
            location: format!("usbip://127.0.0.1:{}/{BUS_ID}", server.port()),
            server,
            cli,
            serial,
            port: None,
        };

        let port = import.cli.attach(import.server.port(), &import.serial)?;
        import.port = Some(port);
        if import.find_owned_port()?.is_none() {
            return Err(SilentEndpointError::UnverifiedAttach(port));
        }
        let id = endpoint::resolve(&import.serial, port)?;
        if import.find_owned_port()?.is_none() {
            return Err(SilentEndpointError::UnverifiedAttach(port));
        }
        Ok(Self {
            usbip_server_port: import.server.port(),
            vhci_port: port,
            sample_rate,
            _import: import,
            id,
            sink,
        })
    }

    /// Opaque, exact Windows MMDevice ID for this attachment.
    pub fn endpoint_id(&self) -> &str {
        &self.id
    }

    /// Observe the exact endpoint without tearing it down. The owner restores
    /// app routes before dropping the import, including on default conflict.
    pub fn is_present(&self) -> Result<bool, SilentEndpointError> {
        endpoint::is_active(&self.id)
    }

    pub fn diagnostics(&self) -> SilentEndpointDiagnostics {
        SilentEndpointDiagnostics {
            usbip_server_port: self.usbip_server_port,
            vhci_port: self.vhci_port,
            sample_rate: self.sample_rate,
            pcm: self.sink.snapshot(),
        }
    }
}

fn experimental_attach_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    cfg!(debug_assertions) && value.is_some_and(|value| value == "1")
}

#[cfg(test)]
#[test]
fn usbip_attach_requires_debug_opt_in() {
    use std::ffi::OsStr;

    assert!(!experimental_attach_enabled(None));
    assert!(!experimental_attach_enabled(Some(OsStr::new("0"))));
    assert_eq!(
        experimental_attach_enabled(Some(OsStr::new("1"))),
        cfg!(debug_assertions)
    );
}

fn render_config(serial: String, use_96k: bool) -> Uac2Config {
    Uac2Config {
        vendor_id: VENDOR_ID,
        product_id: PRODUCT_ID,
        bcd_device: 0x0100,
        manufacturer: "Moiren".into(),
        product: PRODUCT_NAME.into(),
        serial,
        sample_rate: if cfg!(debug_assertions) && use_96k {
            96_000
        } else {
            48_000
        },
        playback_channels: CHANNELS,
        capture_channels: 0,
        playback_name: Some(PRODUCT_NAME.into()),
        capture_name: None,
        capture_connector: false,
    }
}

#[cfg(test)]
#[test]
fn render_descriptor_stays_stereo_24_in_32_with_a_fixed_clock_and_no_capture() {
    use usbip_audio::{Setup, UsbDevice};

    for use_96k in [false, true] {
        let device = Uac2Device::new(
            render_config("MOIREN1".into(), use_96k),
            Discard::new(false),
        )
        .unwrap();
        let rate: u32 = if cfg!(debug_assertions) && use_96k {
            96_000
        } else {
            48_000
        };
        assert_eq!(device.config().sample_rate, rate);
        assert_eq!(device.config().playback_channels, 2);
        let descriptor = device.configuration_descriptor();
        assert_eq!(
            descriptor[4], 2,
            "one control interface, one streaming interface"
        );
        assert!(
            descriptor
                .windows(6)
                .any(|bytes| bytes == [6, 0x24, 2, 1, 4, 24])
        );
        assert!(device.iso_endpoint(0x01).is_some());
        assert!(device.iso_endpoint(0x82).is_none());
        let clock = Setup {
            request_type: 0xa1,
            request: 0x01,
            value: 0x0100,
            index: 0x0100,
            length: 4,
        };
        assert_eq!(device.control(clock, &[]).unwrap(), rate.to_le_bytes());
        let range = device
            .control(
                Setup {
                    request: 0x02,
                    length: 14,
                    ..clock
                },
                &[],
            )
            .unwrap();
        assert_eq!(&range[..2], &1u16.to_le_bytes());
        assert_eq!(&range[2..6], &rate.to_le_bytes());
        assert_eq!(&range[6..10], &rate.to_le_bytes());
        assert_eq!(&range[10..], &0u32.to_le_bytes());
    }
}

impl Uac2Streams for Discard {
    fn playback(&self, frame: u64, samples: &[i32]) {
        Discard::playback(self, frame, samples);
    }

    fn capture(&self, _frame: u64, samples: &mut [i32]) {
        // The descriptor exposes no capture endpoint.
        samples.fill(0);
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
    fn find_owned_port(&self) -> Result<Option<u16>, SilentEndpointError> {
        self.cli
            .find_owned_port(&self.location, &self.serial, self.port)
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        // Even a failed or timed-out attach can have committed in VHCI.
        // Re-read ownership immediately before calling the port-only detach.
        match self.find_owned_port() {
            Ok(Some(port)) => {
                if let Err(error) = self.cli.detach(port) {
                    log::warn!(target: LOG_TARGET, "silent endpoint detach failed: {error}");
                }
            }
            Ok(None) if self.port.is_some() => {
                log::debug!(target: LOG_TARGET, "silent endpoint VHCI ownership was no longer verified");
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!(target: LOG_TARGET, "silent endpoint detach verification failed: {error}");
            }
        }
        self.server.remove(BUS_ID);
    }
}
