//! Step native workers explicitly to exercise the live mixed-backend graph.
use super::*;
use crate::native::{NativeStream, StereoFrame};
use std::{
    collections::BTreeMap,
    sync::{Mutex, mpsc},
};

const ASIO: &str = "asio:{01234567-89AB-CDEF-0123-456789ABCDEF}";
const WASAPI_CAPTURE: &str = "{wasapi-capture}";
const WASAPI_RENDER: &str = "{wasapi-render}";
const ASIO_MARKER: StereoFrame = [0.625, -0.25];
const WASAPI_MARKER: StereoFrame = [-0.375, 0.5];

fn device(backend: AudioBackend, clock_role: ClockRole) -> DeviceOptions {
    match backend {
        AudioBackend::Asio => DeviceOptions {
            period_frames: Some(256),
            ..physical_device(clock_role)
        },
        AudioBackend::Wasapi => DeviceOptions {
            backend,
            mode: DeviceMode::Shared,
            hardware_sample_rate: Some(48_000),
            sample_format: SampleFormat::Float32,
            period_frames: Some(128),
            clock_role,
        },
    }
}

fn project(master: AudioBackend) -> (EngineProject, NodeId) {
    let mut project = EngineProject::default();
    project.processing.engine.processing_sr = 48_000.0;
    project.processing.engine.max_block_frames = 128;
    let mut master_node = None;
    for (capture, capture_id, render, render_id) in [
        (
            AudioBackend::Asio,
            ASIO,
            AudioBackend::Wasapi,
            WASAPI_RENDER,
        ),
        (
            AudioBackend::Wasapi,
            WASAPI_CAPTURE,
            AudioBackend::Asio,
            ASIO,
        ),
    ] {
        let source = project.graph.create_node(NodeKind::Source, 2).unwrap();
        let sink = project.graph.create_node(NodeKind::Sink, 2).unwrap();
        project
            .graph
            .connect(
                project.graph.get_node(source).unwrap().outputs()[0].id(),
                project.graph.get_node(sink).unwrap().inputs()[0].id(),
                Default::default(),
            )
            .unwrap();
        project.nodes.insert(
            source,
            NodeConfig::Input(InputConfig {
                source: InputSource::Physical(endpoint(capture_id)),
                channels: 2,
                device: device(capture, ClockRole::Follower),
            }),
        );
        let role = if render == master {
            master_node = Some(sink);
            ClockRole::Master
        } else {
            ClockRole::Follower
        };
        project.nodes.insert(
            sink,
            NodeConfig::Output(OutputConfig {
                target: OutputTarget::Physical(endpoint(render_id)),
                channels: 2,
                device: device(render, role),
            }),
        );
    }
    (project, master_node.unwrap())
}

struct Steps {
    advance: mpsc::SyncSender<()>,
    completed: mpsc::Receiver<bool>,
}

impl Steps {
    fn completed(&self) -> bool {
        self.completed
            .recv_timeout(Duration::from_secs(3))
            .expect("native worker did not finish its pump cycle")
    }

    fn step(&self) -> bool {
        self.advance.try_send(()).unwrap();
        self.completed()
    }
}

struct SteppedStream {
    info: NativeStreamInfo,
    capture: Option<StereoFrame>,
    expected_render: Option<StereoFrame>,
    packets: usize,
    matched: bool,
    advance: mpsc::Receiver<()>,
    completed: mpsc::SyncSender<bool>,
}

impl SteppedStream {
    fn paired(
        backend: AudioBackend,
        capture: Option<StereoFrame>,
        expected_render: Option<StereoFrame>,
    ) -> (Steps, Self) {
        let (advance_tx, advance) = mpsc::sync_channel(1);
        let (completed, completed_rx) = mpsc::sync_channel(1);
        let device = device(backend, ClockRole::Follower);
        (
            Steps {
                advance: advance_tx,
                completed: completed_rx,
            },
            Self {
                info: NativeStreamInfo {
                    sample_rate: device.hardware_sample_rate.unwrap(),
                    format: device.sample_format,
                    buffer_frames: device.period_frames.unwrap() as u32,
                    channels: 2,
                },
                capture,
                expected_render,
                packets: 0,
                matched: false,
                advance,
                completed,
            },
        )
    }
}

impl NativeStream for SteppedStream {
    fn info(&self) -> NativeStreamInfo {
        self.info
    }

    fn start(&mut self) -> Result<(), BackendError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<(), BackendError> {
        Ok(())
    }

    fn wait(&mut self, _: Duration) -> Result<bool, BackendError> {
        // The first cycle supplies no capture. Each later wake grants a
        // bounded packet burst; channel disconnect also wakes teardown.
        let _ = self.completed.send(std::mem::take(&mut self.matched));
        let advanced = self.advance.recv().is_ok();
        self.packets = if advanced { 4 } else { 0 };
        Ok(advanced)
    }

    fn read(&mut self, output: &mut [StereoFrame]) -> Result<usize, BackendError> {
        let marker = self.capture.expect("render-only stream must not capture");
        if self.packets == 0 {
            return Ok(0);
        }
        self.packets -= 1;
        output.fill(marker);
        Ok(output.len())
    }

    fn write(&mut self, input: &[StereoFrame]) -> Result<usize, BackendError> {
        let [left, right] = self
            .expected_render
            .expect("capture-only stream must not render");
        self.matched |= input
            .iter()
            .any(|frame| (frame[0] - left).abs() < 0.025 && (frame[1] - right).abs() < 0.025);
        Ok(input.len())
    }
}

struct SteppedDevices(Mutex<BTreeMap<&'static str, SteppedStream>>);

impl NativeDevices for SteppedDevices {
    fn resolve(
        &self,
        selector: &EndpointSelector,
        _: DeviceOptions,
        _: bool,
    ) -> Result<Resolved, BackendError> {
        let EndpointSelector::PinnedEndpoint { endpoint_id, .. } = selector else {
            panic!("test requires a pinned endpoint");
        };
        Ok(Resolved::Native(endpoint_id.clone()))
    }

    fn factory(&self, group: &Group, _: u32) -> Result<StreamFactory, BackendError> {
        let stream = self
            .0
            .lock()
            .unwrap()
            .remove(group.id.as_str())
            .unwrap_or_else(|| panic!("unexpected or duplicate group: {}", group.id));
        assert_eq!(group.backend == AudioBackend::Asio, group.id == ASIO);
        assert_eq!(group.input.is_some(), stream.capture.is_some());
        assert_eq!(group.output.is_some(), stream.expected_render.is_some());
        Ok(Box::new(move || Ok(Box::new(stream))))
    }
}

fn assert_mixed_transport(master: AudioBackend) {
    let (project, master_node) = project(master);
    let (asio, asio_stream) =
        SteppedStream::paired(AudioBackend::Asio, Some(ASIO_MARKER), Some(WASAPI_MARKER));
    let (capture, capture_stream) =
        SteppedStream::paired(AudioBackend::Wasapi, Some(WASAPI_MARKER), None);
    let (render, render_stream) =
        SteppedStream::paired(AudioBackend::Wasapi, None, Some(ASIO_MARKER));
    let native = SteppedDevices(Mutex::new(BTreeMap::from([
        (ASIO, asio_stream),
        (WASAPI_CAPTURE, capture_stream),
        (WASAPI_RENDER, render_stream),
    ])));
    let backend = backend::<f64>(&Arc::default());
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let request = request(&project, &host);
    assert_eq!(
        requested_clock(&request),
        Ok(ProjectClock::Physical(master_node))
    );
    let cancel = CancellationToken::default();
    let prepared = backend
        .prepare_with_native(request, &cancel, &native)
        .unwrap();
    assert!(native.0.lock().unwrap().is_empty());

    let owner = attach(&project, prepared, cancel);
    // Drop the controls before the owner even if an assertion unwinds.
    let (asio, capture, render) = (asio, capture, render);
    let (master_steps, render_follower_steps) = match master {
        AudioBackend::Asio => (&asio, &render),
        AudioBackend::Wasapi => (&render, &asio),
    };
    let initial = owner.timeline().unwrap();
    assert_eq!(initial.frame, 0);
    owner.activate().unwrap();
    for steps in [&asio, &capture, &render] {
        assert!(!steps.completed());
    }
    assert_eq!(owner.status(), OwnerStatus::Running);

    let mut master_received = false;
    let mut follower_received = false;
    for _ in 0..12 {
        let before = owner.timeline().unwrap();
        capture.step();
        assert_eq!(owner.timeline(), Some(before));
        master_received |= master_steps.step();
        let after = owner.timeline().unwrap();
        assert!(after.frame >= before.frame);
        follower_received |= render_follower_steps.step();
        assert_eq!(owner.timeline(), Some(after));
        if master_received && follower_received {
            break;
        }
    }
    assert!(
        master_received,
        "the master never rendered the other backend's capture"
    );
    assert!(
        follower_received,
        "the follower never rendered the other backend's capture"
    );

    let timeline = owner.timeline().unwrap();
    assert!(timeline.frame > initial.frame);
    assert_eq!(
        (timeline.epoch, timeline.revision),
        (initial.epoch, initial.revision)
    );
    let snapshot = backend.observations().snapshot().unwrap();
    assert!(snapshot.running);
    assert_eq!(snapshot.streams.len(), 4);
    assert!(
        snapshot
            .streams
            .iter()
            .all(|stream| !stream.absent && stream.open_error.is_none())
    );
    let masters: Vec<_> = snapshot
        .streams
        .iter()
        .filter(|stream| stream.master)
        .collect();
    let [observed_master] = masters.as_slice() else {
        panic!("expected one live render master, got {masters:?}");
    };
    assert_eq!(observed_master.node, master_node);
    assert!(!observed_master.input);
    assert_eq!(observed_master.requested.backend, master);
    assert_eq!(
        observed_master.engine_blocks * project.processing.engine.max_block_frames as u64,
        timeline.frame
    );

    owner.cancel();
    drop((asio, capture, render));
    let returned = owner.stop_and_join();
    assert_eq!(returned.error, None);
    assert_eq!(returned.engine.unwrap().timeline(), timeline.frame);
    assert!(backend.observations().snapshot().is_none());
}

#[test]
fn mixed_asio_wasapi_with_asio_master() {
    assert_mixed_transport(AudioBackend::Asio);
}

#[test]
fn mixed_asio_wasapi_with_wasapi_master() {
    assert_mixed_transport(AudioBackend::Wasapi);
}

#[test]
fn mixed_asio_wasapi_rejects_two_resolved_asio_drivers_before_open() {
    let (mut project, _) = project(AudioBackend::Wasapi);
    let input = project
        .nodes
        .values_mut()
        .find_map(|config| match config {
            NodeConfig::Input(input) if input.device.backend == AudioBackend::Asio => Some(input),
            _ => None,
        })
        .unwrap();
    input.source = InputSource::Physical(endpoint("asio:{11111111-2222-3333-4444-555555555555}"));
    let native = native_devices(Default::default());
    let backend = ProfessionalBackend::<f64>::new().unwrap();
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let (host, _rt) = bus.create_host(8).unwrap();
    let result = backend.prepare_with_native(
        request(&project, &host),
        &CancellationToken::default(),
        &native,
    );
    assert!(
        matches!(result, Err(BackendError::Unsupported { detail, .. })
            if detail.contains("one driver session at a time"))
    );
    assert_eq!(native.probe.opened.load(Ordering::Acquire), 0);
}
