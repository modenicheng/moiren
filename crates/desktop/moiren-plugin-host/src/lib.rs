//! Dedicated host for split plugin UI lifecycles and native Win32 editor windows.
//!
//! All `unsafe` Win32 FFI is isolated inside `win.rs`; this crate exposes a
//! safe interface implementing [`moiren_engine::host::PluginLifecycleHost`].
//! Other targets build the stub backend in `stub.rs`.

// The non-Windows stub does not consume the Win32 host surface; the
// Windows backend is the only consumer of these messages and helpers.
#![cfg_attr(not(windows), allow(dead_code))]
// The safe interface in this file denies unsafe outright; `win` opts in
// locally, and every other module forbids it.
#![deny(unsafe_code)]

#[cfg(windows)]
#[forbid(unsafe_code)]
mod icons;
#[cfg(not(windows))]
#[forbid(unsafe_code)]
mod stub;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win;

/// The plugin strip's GDI colors that mirror desktop theme tokens, as
/// `0x00BBGGRR` values. The strip renders through GDI, so it cannot consume
/// the desktop crate's `Hsla` tokens directly and hand-copies them in
/// `win.rs`. Publishing the copies lets the desktop crate keep its drift
/// guard next to the tokens: when the theme changes, that test goes red and
/// forces the mirrors to be re-synced.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripThemeMirrors {
    /// Editor background; mirrors theme `SURFACE`.
    pub surface: u32,
    /// Strip divider; mirrors theme `BORDER`.
    pub border: u32,
    /// Hovered icon strokes; mirrors theme `TEXT`.
    pub text: u32,
}

#[cfg(windows)]
pub const STRIP_THEME_MIRRORS: StripThemeMirrors = win::STRIP_THEME_MIRRORS;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use moiren_core::graph::NodeId;
use moiren_engine::{
    host::{CancellationToken, PluginLifecycleHost},
    processor::{PluginSettings, PreparedPluginInstance},
};
use moiren_plugins::{
    PluginDescriptor, PluginError, PluginInstance, PluginInstanceId, PluginParameterSpec,
    PluginProcessAudio, PluginProcessError, spec::PluginParamEvent,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginLiveStatus {
    pub live: bool,
    pub has_editor: bool,
    pub editor_open: bool,
    pub last_error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct WakeHandle {
    #[cfg(windows)]
    inner: win::WinWake,
    #[cfg(not(windows))]
    inner: (),
}

impl WakeHandle {
    pub(crate) fn wake(&self) {
        #[cfg(windows)]
        self.inner.wake();
    }
}

pub(crate) struct PreparedPayload {
    pub(crate) id: PluginInstanceId,
    pub(crate) audio: Box<dyn PluginInstance>,
    pub(crate) parameters: Vec<PluginParameterSpec>,
    pub(crate) initial_values: Vec<f64>,
    pub(crate) channels: usize,
}

pub(crate) enum UiCommand {
    Instantiate {
        req_id: u64,
        node: NodeId,
        // Boxed to keep the other variants small: the descriptor grew past
        // clippy::large_enum_variant's threshold when it gained `buses`.
        descriptor: Box<PluginDescriptor>,
        sample_rate: f64,
        max_block_frames: usize,
        preset: Option<Arc<[u8]>>,
        reply: mpsc::SyncSender<Result<PreparedPayload, PluginError>>,
    },
    CancelInstantiate(u64),
    ReleaseAudio {
        id: PluginInstanceId,
        audio: Box<dyn PluginInstance>,
    },
    OpenEditor {
        node: NodeId,
        title: String,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    CloseEditor(NodeId),
    CloseAllEditors,
    FlushAllStates {
        reply: mpsc::SyncSender<Vec<(NodeId, Arc<[u8]>)>>,
    },
    Shutdown,
}

#[derive(Default)]
pub(crate) struct SharedHostState {
    pub(crate) statuses: Mutex<BTreeMap<NodeId, PluginLiveStatus>>,
    pub(crate) dirty_checkpoints: Mutex<HashMap<NodeId, Arc<[u8]>>>,
}

impl SharedHostState {
    pub(crate) fn push_dirty_checkpoint(&self, node: NodeId, state: Arc<[u8]>) {
        self.dirty_checkpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(node, state);
    }

    pub(crate) fn update_status(&self, node: NodeId, status: Option<PluginLiveStatus>) {
        let mut statuses = self.statuses.lock().unwrap_or_else(|p| p.into_inner());
        match status {
            Some(status) => {
                statuses.insert(node, status);
            }
            None => {
                statuses.remove(&node);
            }
        }
    }
}

struct HostedPluginAudio {
    id: PluginInstanceId,
    inner: Option<Box<dyn PluginInstance>>,
    tx: mpsc::Sender<UiCommand>,
    wake: WakeHandle,
}

impl PluginInstance for HostedPluginAudio {
    fn descriptor(&self) -> &PluginDescriptor {
        self.inner
            .as_ref()
            .expect("audio half stays live until Drop")
            .descriptor()
    }

    fn parameters(&self) -> &[PluginParameterSpec] {
        self.inner
            .as_ref()
            .expect("audio half stays live until Drop")
            .parameters()
    }

    fn latency_frames(&self) -> u32 {
        self.inner
            .as_ref()
            .expect("audio half stays live until Drop")
            .latency_frames()
    }

    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        events: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        self.inner
            .as_mut()
            .expect("audio half stays live until Drop")
            .process(audio, events)
    }
}

impl Drop for HostedPluginAudio {
    fn drop(&mut self) {
        if let Some(audio) = self.inner.take() {
            // Non-blocking enqueue so engine RT retirement never stalls on STA UI work.
            let _ = self.tx.send(UiCommand::ReleaseAudio { id: self.id, audio });
            self.wake.wake();
        }
    }
}

pub struct PluginUiHost {
    next_req_id: AtomicU64,
    tx: mpsc::Sender<UiCommand>,
    wake: WakeHandle,
    shared: Arc<SharedHostState>,
    shutdown_called: AtomicBool,
    #[cfg(windows)]
    backend: Mutex<Option<win::WinBackend>>,
    #[cfg(not(windows))]
    backend: Mutex<Option<stub::StubBackend>>,
}

impl PluginUiHost {
    pub fn new() -> Result<Arc<Self>, String> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(SharedHostState::default());
        #[cfg(windows)]
        let (wake, backend) = win::WinBackend::spawn(rx, Arc::clone(&shared))?;
        #[cfg(not(windows))]
        let (wake, backend) = stub::StubBackend::spawn(rx, Arc::clone(&shared))?;
        Ok(Arc::new(Self {
            next_req_id: AtomicU64::new(1),
            tx,
            wake: WakeHandle { inner: wake },
            shared,
            shutdown_called: AtomicBool::new(false),
            backend: Mutex::new(Some(backend)),
        }))
    }

    pub fn open_editor(&self, node: NodeId, title: String) -> Result<(), String> {
        if self.shutdown_called.load(Ordering::Acquire) {
            return Err("plugin UI host is stopped".into());
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(UiCommand::OpenEditor {
                node,
                title,
                reply: reply_tx,
            })
            .map_err(|_| "plugin UI thread unavailable".to_owned())?;
        self.wake.wake();
        match reply_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(res) => res,
            Err(_) => Err("timed out waiting for plugin editor".into()),
        }
    }

    pub fn close_editor(&self, node: NodeId) {
        if self.shutdown_called.load(Ordering::Acquire) {
            return;
        }
        let _ = self.tx.send(UiCommand::CloseEditor(node));
        self.wake.wake();
    }

    pub fn close_all_editors(&self) {
        if self.shutdown_called.load(Ordering::Acquire) {
            return;
        }
        let _ = self.tx.send(UiCommand::CloseAllEditors);
        self.wake.wake();
    }

    pub fn flush_all_states(&self) -> Vec<(NodeId, Arc<[u8]>)> {
        if self.shutdown_called.load(Ordering::Acquire) {
            return Vec::new();
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(UiCommand::FlushAllStates { reply: reply_tx })
            .is_err()
        {
            return Vec::new();
        }
        self.wake.wake();
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_default()
    }

    pub fn drain_dirty_checkpoints(&self) -> Vec<(NodeId, Arc<[u8]>)> {
        let mut map = self
            .shared
            .dirty_checkpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        map.drain().collect()
    }

    pub fn live_statuses(&self) -> BTreeMap<NodeId, PluginLiveStatus> {
        self.shared
            .statuses
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn shutdown(&self) {
        if self.shutdown_called.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.tx.send(UiCommand::Shutdown);
        self.wake.wake();
        if let Some(backend) = self
            .backend
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            backend.join();
        }
    }
}

impl Drop for PluginUiHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl PluginLifecycleHost for PluginUiHost {
    fn instantiate(
        &self,
        node: NodeId,
        settings: &PluginSettings,
        sample_rate: f64,
        max_block_frames: usize,
        cancel: &CancellationToken,
    ) -> Result<PreparedPluginInstance, PluginError> {
        if self.shutdown_called.load(Ordering::Acquire) {
            return Err(PluginError::Init("plugin UI host stopped".into()));
        }
        if cancel.is_cancelled() {
            return Err(PluginError::Init("plugin instantiation cancelled".into()));
        }
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(UiCommand::Instantiate {
                req_id,
                node,
                descriptor: Box::new(settings.descriptor.clone()),
                sample_rate,
                max_block_frames,
                preset: settings.preset.clone(),
                reply: reply_tx,
            })
            .map_err(|_| PluginError::Init("plugin UI thread disconnected".into()))?;
        self.wake.wake();

        loop {
            if cancel.is_cancelled() {
                let _ = self.tx.send(UiCommand::CancelInstantiate(req_id));
                self.wake.wake();
                return Err(PluginError::Init("plugin instantiation cancelled".into()));
            }
            match reply_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(payload)) => {
                    let wrapped = HostedPluginAudio {
                        id: payload.id,
                        inner: Some(payload.audio),
                        tx: self.tx.clone(),
                        wake: self.wake.clone(),
                    };
                    return Ok(PreparedPluginInstance {
                        instance: Box::new(wrapped),
                        parameters: payload.parameters,
                        initial_values: payload.initial_values,
                        channels: payload.channels,
                    });
                }
                Ok(Err(err)) => return Err(err),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(PluginError::Init("plugin UI thread disconnected".into()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_core::graph::{LogicalGraph, NodeKind};
    use moiren_plugins::spec::{PluginBusLayout, PluginDescriptor, PluginFormat};

    #[test]
    fn sta_host_spawns_cancels_cleanly_and_shuts_down() {
        let host = PluginUiHost::new().expect("spawn plugin UI host");
        assert!(host.live_statuses().is_empty());
        assert!(host.drain_dirty_checkpoints().is_empty());

        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");
        let token = CancellationToken::default();
        token.cancel();
        let settings = PluginSettings {
            descriptor: PluginDescriptor {
                format: PluginFormat::Vst3,
                path: std::path::PathBuf::from("nonexistent.vst3"),
                id: "00000000000000000000000000000000".into(),
                name: "Missing".into(),
                vendor: String::new(),
                version: String::new(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: true,
                categories: Vec::new(),
                buses: PluginBusLayout::default(),
            },
            parameters: Vec::new(),
            preset: None,
            preset_program: None,
            state_revision: 0,
        };
        let err = host
            .instantiate(node, &settings, 48_000.0, 256, &token)
            .err()
            .expect("cancelled instantiate fails");
        assert!(err.to_string().contains("cancelled"));
        assert!(host.open_editor(node, "Missing".into()).is_err());

        host.shutdown();
        host.shutdown();
    }
}
