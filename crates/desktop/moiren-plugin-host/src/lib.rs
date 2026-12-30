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
    PluginController, PluginDescriptor, PluginError, PluginInstance, PluginInstanceId,
    PluginParameterSpec, PluginProcessAudio, PluginProcessError, spec::PluginParamEvent,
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
        // Factory preset index (`PluginSettings::preset_program`). It travels
        // with the chunk because the app layer validates that at most one
        // form is set, and the host must honour whichever is present — the
        // same contract the engine's single-owner construction upholds.
        preset_program: Option<u32>,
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

/// Restores a freshly split-instantiated plugin to the configuration the
/// candidate graph carries, in the same order as the engine's single-owner
/// construction (`PluginProcessor::new`): a captured state chunk first, then
/// a factory preset index. Every failure is the plugin's own and propagates
/// so the caller can tear the half-built instance down and report it.
pub(crate) fn restore_controller_state(
    controller: &mut dyn PluginController,
    preset: Option<&[u8]>,
    preset_program: Option<u32>,
) -> Result<(), PluginError> {
    if let Some(bytes) = preset {
        controller.load_state(bytes)?;
    }
    if let Some(program) = preset_program {
        controller.select_preset(program)?;
    }
    Ok(())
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

/// The command `instantiate` hands to the STA thread. Kept as a function so
/// a test can pin that every `PluginSettings` restore field — the chunk and
/// the factory program — travels with it; dropping one here silently
/// discards the user's preset selection on the desktop host.
fn instantiate_command(
    req_id: u64,
    node: NodeId,
    settings: &PluginSettings,
    sample_rate: f64,
    max_block_frames: usize,
    reply: mpsc::SyncSender<Result<PreparedPayload, PluginError>>,
) -> UiCommand {
    UiCommand::Instantiate {
        req_id,
        node,
        descriptor: Box::new(settings.descriptor.clone()),
        sample_rate,
        max_block_frames,
        preset: settings.preset.clone(),
        preset_program: settings.preset_program,
        reply,
    }
}

/// Handles cancellation observed while waiting for the STA reply. If the STA
/// already pushed `Ok(payload)` before noticing the cancel, the STA has
/// inserted `payload.id` into `entries`/`active_by_node`, so `audio` must be
/// sent back via `ReleaseAudio` for STA reclamation instead of sending
/// `CancelInstantiate` (and without dropping `audio` on the caller thread).
/// Otherwise this waits for the answer the in-flight `Instantiate` command
/// must produce: returning before it arrives would drop an already-buffered
/// payload with the receiver and leave its host entry behind.
fn cancel_instantiate(
    req_id: u64,
    reply_rx: &mpsc::Receiver<Result<PreparedPayload, PluginError>>,
    tx: &mpsc::Sender<UiCommand>,
    wake: impl FnOnce(),
) -> PluginError {
    match reply_rx.try_recv() {
        Ok(Ok(payload)) => {
            let _ = tx.send(UiCommand::ReleaseAudio {
                id: payload.id,
                audio: payload.audio,
            });
            wake();
        }
        Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {}
        Err(mpsc::TryRecvError::Empty) => {
            // The Instantiate command was sent before this cancel on the same
            // sender, so the STA handles it first and always answers. Keep the
            // receiver alive until that answer arrives; a payload the STA
            // managed to create must come back through ReleaseAudio on the STA
            // thread instead of being dropped here with the receiver.
            let _ = tx.send(UiCommand::CancelInstantiate(req_id));
            wake();
            match reply_rx.recv() {
                Ok(Ok(payload)) => {
                    let _ = tx.send(UiCommand::ReleaseAudio {
                        id: payload.id,
                        audio: payload.audio,
                    });
                }
                Ok(Err(_)) | Err(_) => {}
            }
        }
    }
    PluginError::Init("plugin instantiation cancelled".into())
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
            .send(instantiate_command(
                req_id,
                node,
                settings,
                sample_rate,
                max_block_frames,
                reply_tx,
            ))
            .map_err(|_| PluginError::Init("plugin UI thread disconnected".into()))?;
        self.wake.wake();

        loop {
            if cancel.is_cancelled() {
                return Err(cancel_instantiate(req_id, &reply_rx, &self.tx, || {
                    self.wake.wake();
                }));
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
    use moiren_plugins::{
        EditorHostCallbacks, EditorSize, RawWindowHandle,
        spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
    };

    fn missing_descriptor() -> PluginDescriptor {
        PluginDescriptor {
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
        }
    }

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
            descriptor: missing_descriptor(),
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

    #[test]
    fn instantiate_command_carries_the_factory_program_alongside_the_chunk() {
        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");
        let (reply, _keepalive) = mpsc::sync_channel(1);
        for (preset, preset_program) in [(None, Some(4)), (Some(Arc::<[u8]>::from([1u8])), None)] {
            let settings = PluginSettings {
                descriptor: missing_descriptor(),
                parameters: Vec::new(),
                preset: preset.clone(),
                preset_program,
                state_revision: 0,
            };
            let UiCommand::Instantiate {
                preset: sent_preset,
                preset_program: sent_program,
                ..
            } = instantiate_command(7, node, &settings, 48_000.0, 256, reply.clone())
            else {
                panic!("instantiate must produce an Instantiate command");
            };
            assert_eq!(sent_preset, preset);
            assert_eq!(sent_program, preset_program);
        }
    }

    /// Controller double that records the restore calls in order. Only the
    /// restore surface matters here; the editor half is never reached.
    struct RecordingController {
        descriptor: PluginDescriptor,
        calls: Vec<String>,
        rejected_program: Option<u32>,
    }

    impl RecordingController {
        fn new(rejected_program: Option<u32>) -> Self {
            Self {
                descriptor: missing_descriptor(),
                calls: Vec::new(),
                rejected_program,
            }
        }
    }

    impl PluginController for RecordingController {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }

        fn parameters(&self) -> &[PluginParameterSpec] {
            &[]
        }

        fn has_editor(&self) -> bool {
            false
        }

        fn is_editor_open(&self) -> bool {
            false
        }

        fn open_editor(
            &mut self,
            _parent: RawWindowHandle,
            _scale: f32,
            _callbacks: Arc<dyn EditorHostCallbacks>,
        ) -> Result<EditorSize, PluginError> {
            Err(PluginError::Init(
                "no editor on the recording controller".into(),
            ))
        }

        fn close_editor(&mut self) {}

        fn set_editor_scale(&mut self, _scale: f32) -> Result<Option<EditorSize>, PluginError> {
            Ok(None)
        }

        fn resize_editor(&mut self, _size: EditorSize) -> Result<EditorSize, PluginError> {
            Err(PluginError::Init(
                "no editor on the recording controller".into(),
            ))
        }

        fn idle(&mut self) {}

        fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError> {
            self.calls.push(format!("load_state:{data:?}"));
            Ok(())
        }

        fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
            Ok(None)
        }

        fn preset_names(&self) -> Vec<String> {
            Vec::new()
        }

        fn select_preset(&mut self, index: u32) -> Result<(), PluginError> {
            self.calls.push(format!("select_preset:{index}"));
            if self.rejected_program == Some(index) {
                return Err(PluginError::State("program rejected by plugin".into()));
            }
            Ok(())
        }

        fn parameter_value(&self, _id: u32) -> Result<Option<f64>, PluginError> {
            Ok(None)
        }

        fn take_state_dirty(&mut self) -> bool {
            false
        }

        fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>) {
            drop(audio);
        }
    }

    #[test]
    fn restore_selects_the_factory_program_when_no_chunk_is_set() {
        let mut controller = RecordingController::new(None);
        restore_controller_state(&mut controller, None, Some(3)).expect("program restore");
        assert_eq!(controller.calls, ["select_preset:3"]);
    }

    #[test]
    fn restore_applies_the_chunk_before_the_factory_program() {
        let mut controller = RecordingController::new(None);
        restore_controller_state(&mut controller, Some(&[7, 8]), Some(1)).expect("restore");
        assert_eq!(controller.calls, ["load_state:[7, 8]", "select_preset:1"]);
    }

    #[test]
    fn restore_with_nothing_configured_leaves_the_instance_untouched() {
        let mut controller = RecordingController::new(None);
        restore_controller_state(&mut controller, None, None).expect("no-op restore");
        assert!(controller.calls.is_empty());
    }

    #[test]
    fn restore_propagates_a_rejected_factory_program() {
        let mut controller = RecordingController::new(Some(2));
        let err = restore_controller_state(&mut controller, None, Some(2))
            .expect_err("a rejected program fails the restore");
        assert!(matches!(err, PluginError::State(_)));
        assert_eq!(controller.calls, ["select_preset:2"]);
    }

    struct DropFlagInstance {
        descriptor: PluginDescriptor,
        dropped: Arc<AtomicBool>,
    }

    impl PluginInstance for DropFlagInstance {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }

        fn parameters(&self) -> &[PluginParameterSpec] {
            &[]
        }

        fn latency_frames(&self) -> u32 {
            0
        }

        fn process(
            &mut self,
            _audio: PluginProcessAudio<'_, '_>,
            _events: &[PluginParamEvent],
        ) -> Result<(), PluginProcessError> {
            Ok(())
        }
    }

    impl Drop for DropFlagInstance {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    #[test]
    fn cancel_after_reply_sends_release_audio_without_dropping_on_caller() {
        let (tx, rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicBool::new(false));
        let instance_id = PluginInstanceId(42);
        reply_tx
            .send(Ok(PreparedPayload {
                id: instance_id,
                audio: Box::new(DropFlagInstance {
                    descriptor: missing_descriptor(),
                    dropped: Arc::clone(&dropped),
                }),
                parameters: Vec::new(),
                initial_values: Vec::new(),
                channels: 2,
            }))
            .expect("send reply");

        let woke = AtomicBool::new(false);
        let err = cancel_instantiate(9, &reply_rx, &tx, || {
            woke.store(true, Ordering::Release);
        });
        assert!(err.to_string().contains("cancelled"));
        assert!(woke.load(Ordering::Acquire));
        assert!(
            !dropped.load(Ordering::Acquire),
            "audio must not be dropped on the caller thread"
        );
        let cmd = rx.try_recv().expect("expected ReleaseAudio command");
        assert!(
            matches!(cmd, UiCommand::ReleaseAudio { id, .. } if id == instance_id),
            "expected ReleaseAudio for instance 42, not CancelInstantiate"
        );
        assert!(
            rx.try_recv().is_err(),
            "must not also send CancelInstantiate"
        );
        drop(cmd);
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn cancel_with_empty_reply_sends_cancel_instantiate() {
        let (tx, rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let woke = AtomicBool::new(false);
        let err = cancel_instantiate(11, &reply_rx, &tx, || {
            woke.store(true, Ordering::Release);
            reply_tx
                .send(Err(PluginError::Init("cancelled".into())))
                .expect("the STA answers the cancelled instantiate");
        });
        assert!(err.to_string().contains("cancelled"));
        assert!(woke.load(Ordering::Acquire));
        assert!(matches!(
            rx.try_recv(),
            Ok(UiCommand::CancelInstantiate(11))
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn cancel_waits_for_a_late_reply_and_releases_audio() {
        let (tx, rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicBool::new(false));
        let instance_id = PluginInstanceId(43);
        let payload = PreparedPayload {
            id: instance_id,
            audio: Box::new(DropFlagInstance {
                descriptor: missing_descriptor(),
                dropped: Arc::clone(&dropped),
            }),
            parameters: Vec::new(),
            initial_values: Vec::new(),
            channels: 2,
        };
        let err = cancel_instantiate(15, &reply_rx, &tx, || {
            reply_tx.send(Ok(payload)).expect("send the late reply");
        });
        assert!(err.to_string().contains("cancelled"));
        assert!(
            !dropped.load(Ordering::Acquire),
            "audio must return to the STA, not drop on the caller thread"
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(UiCommand::CancelInstantiate(15))
        ));
        let release = rx.try_recv().expect("expected ReleaseAudio");
        assert!(
            matches!(release, UiCommand::ReleaseAudio { id, .. } if id == instance_id),
            "expected ReleaseAudio for the late instance"
        );
        assert!(rx.try_recv().is_err());
        drop(release);
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn cancel_after_error_or_disconnect_sends_no_command() {
        let (tx, rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        reply_tx
            .send(Err(PluginError::Init("boom".into())))
            .expect("send error reply");
        let woke = AtomicBool::new(false);
        let _ = cancel_instantiate(12, &reply_rx, &tx, || {
            woke.store(true, Ordering::Release);
        });
        assert!(!woke.load(Ordering::Acquire));
        assert!(rx.try_recv().is_err());

        drop(reply_tx);
        let _ = cancel_instantiate(13, &reply_rx, &tx, || {
            woke.store(true, Ordering::Release);
        });
        assert!(!woke.load(Ordering::Acquire));
        assert!(rx.try_recv().is_err());
    }
}
