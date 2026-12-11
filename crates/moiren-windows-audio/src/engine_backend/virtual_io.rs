//! A VAD carrier can fail without retiring the Engine or its clock.
use super::*;
use crate::virtual_owner::{
    BoundaryProbe, VirtualBoundaryRequest, VirtualMicrophoneSink, VirtualPlaybackSource,
    VirtualSessions, bind_microphone_sink, bind_playback_source,
};
use moiren_engine::{
    boundary::{BoundaryReport, RtAudioSink, RtAudioSource},
    buffer::{AudioBlock, AudioBlockMut},
    host::{OwnerStatus, UnsupportedKind},
    node::VirtualEndpointId,
    processor::ProcessContext,
};
use observations::BoundaryState;
use rtrb::RingBuffer;
use rtrb::{Consumer, Producer};
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread::{self, JoinHandle},
};

const POLL: Duration = Duration::from_millis(10);
const RETRY: Duration = Duration::from_millis(250);

type Live<T> = (T, Arc<AtomicBool>, Option<Arc<AtomicBool>>, Arc<AtomicU64>);

struct Boundary<T> {
    channels: usize,
    state: Arc<BoundaryState>,
    incoming: Consumer<Live<T>>,
    retired: Producer<Live<T>>,
    live: Option<Live<T>>,
    timeline: Arc<AtomicU64>,
    observed_timeline: u64,
    stop: CancellationToken,
    worker: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Boundary<T> {
    fn new(
        request: VirtualBoundaryRequest,
        state: Arc<BoundaryState>,
        timeline: Arc<AtomicU64>,
        prepare: impl Fn(
            &CancellationToken,
            &mut VirtualSessions,
        ) -> Result<(T, Arc<BoundaryProbe>), BackendError>
        + Send
        + 'static,
    ) -> Self {
        let (mut send, incoming) = RingBuffer::new(1);
        let (retired, mut reclaim) = RingBuffer::new(1);
        let stop = CancellationToken::default();
        let worker_stop = stop.clone();
        let worker_state = state.clone();
        let guard = moiren_engine::threads::register_thread(
            "moiren-vad-boundary",
            moiren_engine::threads::ThreadClass::Control,
        );
        let worker = thread::Builder::new()
            .name("moiren-vad-boundary".into())
            .spawn(move || {
                guard.enter();
                // A rejected plan never renders and never claims native PCM.
                while !worker_state.rendered.load(Ordering::Acquire) {
                    if worker_stop.wait_cancelled(POLL) {
                        return;
                    }
                }
                let mut reported = false;
                while !worker_stop.is_cancelled() {
                    drop(reclaim.pop());
                    if let Ok(slot) = send.write_chunk_uninit(1) {
                        let mut sessions = VirtualSessions::default();
                        let result = (|| {
                            let (boundary, probe) = prepare(&worker_stop, &mut sessions)?;
                            sessions.activate()?;
                            let native_failed = sessions.failure_flag();
                            loop {
                                if worker_stop.is_cancelled() || revoked(&native_failed) {
                                    return Err(BackendError::Cancelled);
                                }
                                match sessions.status() {
                                    OwnerStatus::Running => break,
                                    OwnerStatus::Starting => { worker_stop.wait_cancelled(POLL); }
                                    OwnerStatus::Failed(error) => return Err(error),
                                }
                            }
                            let live = Arc::new(AtomicBool::new(false));
                            let reset = sessions.timeline_resets().pop().expect("one VAD reset epoch");
                            let payload = (boundary, live.clone(), native_failed.clone(), reset);
                            *worker_state.probe.lock().unwrap_or_else(|p| p.into_inner()) = Some((live.clone(), native_failed.clone(), probe));
                            slot.fill_from_iter(Some(payload));
                            reported = false;
                            let exit = loop {
                                drop(reclaim.pop());
                                if worker_stop.wait_cancelled(POLL) || revoked(&native_failed) {
                                    break Ok(());
                                }
                                if let OwnerStatus::Failed(error) = sessions.status() {
                                    break Err(error);
                                }
                            };
                            live.store(true, Ordering::Release);
                            exit
                        })();
                        *worker_state.probe.lock().unwrap_or_else(|p| p.into_inner()) = None;
                        let join = sessions.stop_and_join();
                        if let Err(error) = result.and(join)
                            && !matches!(error, BackendError::Cancelled)
                            && !reported && !worker_stop.is_cancelled()
                        {
                            log::warn!(target: "moiren::audio::vad", "VAD boundary {} is unavailable; retrying: {error}", request.endpoint_id);
                            reported = true;
                        }
                    }
                    worker_stop.wait_cancelled(RETRY);
                }
            });
        let worker = match worker {
            Ok(worker) => Some(worker),
            Err(error) => {
                log::warn!(target: "moiren::audio::vad", "cannot start boundary worker for {}: {error}", request.endpoint_id);
                None
            }
        };
        let observed_timeline = timeline.load(Ordering::Acquire);
        Self {
            channels: request.channels,
            state,
            incoming,
            retired,
            live: None,
            timeline,
            observed_timeline,
            stop,
            worker,
        }
    }

    fn block(&mut self) -> Option<&mut Live<T>> {
        self.state.rendered.store(true, Ordering::Release);
        // Reserve reclamation capacity before taking ownership of a carrier.
        if let Ok(slot) = self.retired.write_chunk_uninit(1)
            && let Ok(next) = self.incoming.pop()
        {
            slot.fill_from_iter(self.live.replace(next));
        }
        let live = self.live.as_mut()?;
        let timeline = self.timeline.load(Ordering::Acquire);
        if timeline != self.observed_timeline {
            self.observed_timeline = timeline;
            live.3.fetch_add(1, Ordering::AcqRel);
        }
        (!failed(live)).then_some(live)
    }
}

fn failed<T>((_, failed, native_failed, _): &Live<T>) -> bool {
    failed.load(Ordering::Acquire) || revoked(native_failed)
}

fn revoked(flag: &Option<Arc<AtomicBool>>) -> bool {
    flag.as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
}

impl<T> Drop for Boundary<T> {
    fn drop(&mut self) {
        // Processors are returned by the plan retirement queue, not dropped
        // from the callback. Only this control-side destructor joins.
        self.stop.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl<S: ProcessingSample> RtAudioSource<S> for Boundary<VirtualPlaybackSource> {
    fn channel_count(&self) -> usize {
        self.channels
    }

    fn read(&mut self, ctx: &ProcessContext, mut output: AudioBlockMut<'_, S>) -> BoundaryReport {
        if let Some(live) = self.block() {
            // The native worker may revoke while the SRC is producing this block.
            let report = live.0.read_block(&mut output);
            if !failed(live) {
                return report;
            }
        }
        ConstantSource {
            channels: self.channels,
            value: 0.0,
        }
        .read(ctx, output)
    }
}

impl<S: ProcessingSample> RtAudioSink<S> for Boundary<VirtualMicrophoneSink> {
    fn channel_count(&self) -> usize {
        self.channels
    }

    fn write(&mut self, ctx: &ProcessContext, input: AudioBlock<'_, S>) -> BoundaryReport {
        if let Some(live) = self.block() {
            return live.0.write(ctx, input);
        }
        DiscardSink {
            channels: self.channels,
        }
        .write(ctx, input)
    }
}

pub(super) fn prepare<S: ProcessingSample>(
    backend: &ProfessionalBackend<S>,
    request: &PrepareRequest<'_>,
    rate: u32,
    bindings: &mut NodeBindings<S>,
    cancel: &CancellationToken,
) -> Result<(), BackendError> {
    let config = request.project.processing;
    for (&node, config_node) in &request.project.nodes {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        if request.reuse.iter().any(|&(reused, _)| reused == node) {
            continue;
        }
        let (endpoint_id, channels, playback, device) = match config_node {
            NodeConfig::Input(input) => match input.source {
                InputSource::VirtualPlayback { endpoint_id } => {
                    (endpoint_id, input.channels, true, input.device)
                }
                _ => continue,
            },
            NodeConfig::Output(output) => match output.target {
                OutputTarget::VirtualMicrophone { endpoint_id } => {
                    (endpoint_id, output.channels, false, output.device)
                }
                _ => continue,
            },
            _ => continue,
        };
        let boundary = VirtualBoundaryRequest {
            endpoint_id,
            channels,
            engine_sample_rate: rate,
            max_block_frames: config.engine.max_block_frames,
            audio_byte_budget: config.audio_byte_budget,
            owner_generation: request.owner_generation,
        };
        let state = Arc::new(BoundaryState::default());
        let timeline = backend.virtual_timeline.clone();
        let provider = backend.virtual_provider.clone();
        if playback {
            if let Some(provider) = provider {
                bindings
                    .bind_source(
                        node,
                        Boundary::new(
                            boundary,
                            state.clone(),
                            timeline,
                            move |cancel, sessions| {
                                bind_playback_source(&*provider, boundary, cancel, sessions)
                            },
                        ),
                    )
                    .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
            } else {
                bindings
                    .bind_source(
                        node,
                        Missing {
                            state: state.clone(),
                            channels,
                        },
                    )
                    .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
            }
        } else if let Some(provider) = provider {
            bindings
                .bind_sink(
                    node,
                    Boundary::new(
                        boundary,
                        state.clone(),
                        timeline,
                        move |cancel, sessions| {
                            bind_microphone_sink(&*provider, boundary, cancel, sessions)
                        },
                    ),
                )
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
        } else {
            bindings
                .bind_sink(
                    node,
                    Missing {
                        state: state.clone(),
                        channels,
                    },
                )
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
        }
        backend.observations.register_virtual(
            request.owner_generation,
            virtual_observation(node, endpoint_id, playback, device, channels),
            &state,
        );
    }
    Ok(())
}

struct Missing {
    state: Arc<BoundaryState>,
    channels: usize,
}
impl<S: ProcessingSample> RtAudioSource<S> for Missing {
    fn channel_count(&self) -> usize {
        self.channels
    }
    fn read(&mut self, ctx: &ProcessContext, output: AudioBlockMut<'_, S>) -> BoundaryReport {
        self.state.rendered.store(true, Ordering::Release);
        ConstantSource {
            channels: self.channels,
            value: 0.0,
        }
        .read(ctx, output)
    }
}
impl<S: ProcessingSample> RtAudioSink<S> for Missing {
    fn channel_count(&self) -> usize {
        self.channels
    }
    fn write(&mut self, ctx: &ProcessContext, input: AudioBlock<'_, S>) -> BoundaryReport {
        self.state.rendered.store(true, Ordering::Release);
        DiscardSink {
            channels: self.channels,
        }
        .write(ctx, input)
    }
}

fn virtual_observation(
    node: NodeId,
    endpoint_id: VirtualEndpointId,
    input: bool,
    requested: DeviceOptions,
    channels: usize,
) -> ProfessionalStreamObservation {
    ProfessionalStreamObservation {
        node,
        endpoint: StreamEndpoint::Virtual(endpoint_id),
        input,
        master: false,
        requested,
        // Virtual boundaries bridge kernel PCM at the native rate with no
        // hardware device buffer; SRC to the engine rate stays internal.
        actual: NativeStreamInfo {
            sample_rate: crate::NATIVE_SAMPLE_RATE,
            format: SampleFormat::Float32,
            buffer_frames: 0,
            channels,
        },
        dropped_frames: 0,
        silent_frames: 0,
        xruns: 0,
        native_callbacks: 0,
        native_dropped_frames: 0,
        native_silent_frames: 0,
        native_xruns: 0,
        engine_blocks: 0,
        engine_busy_100ns: 0,
        engine_peak_block_100ns: 0,
        engine_over_budget: 0,
        driver_latency: None,
        queued_boundary: None,
        absent: false,
        open_error: None,
    }
}
