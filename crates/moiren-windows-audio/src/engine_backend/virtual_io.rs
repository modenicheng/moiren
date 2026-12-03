//! Provider sessions enter a control-side guard before any fallible binding.
use super::*;
use crate::virtual_owner::{
    VirtualBoundaryRequest, VirtualSessions, bind_microphone_sink, bind_playback_source,
};
use moiren_engine::host::OwnerStatus;
use moiren_engine::node::VirtualEndpointId;

pub(super) struct VirtualAuxiliary(pub VirtualSessions);

impl AuxiliaryOwner for VirtualAuxiliary {
    fn activate(&self) -> Result<(), BackendError> {
        self.0.activate()
    }
    fn cancel(&self) {
        self.0.cancel();
    }
    fn running(&self) -> bool {
        self.0.status() == OwnerStatus::Running
    }
    fn finished(&self) -> bool {
        matches!(self.0.status(), OwnerStatus::Failed(_))
    }
    fn status(&self) -> OwnerStatus {
        self.0.status()
    }
    fn join(&mut self, _deadline: std::time::Instant) -> Result<(), BackendError> {
        // Software-backed boundary sessions stop cooperatively (event
        // driven, no driver release); no teardown hang mode is known.
        self.0.stop_and_join()
    }
}

pub(super) fn prepare<S: ProcessingSample>(
    request: &PrepareRequest<'_>,
    provider: Option<&dyn VirtualBoundaryProvider>,
    rate: u32,
    bindings: &mut NodeBindings<S>,
    cancel: &CancellationToken,
) -> Result<(VirtualSessions, Vec<NodeId>, Vec<VirtualObservation>), BackendError> {
    // Known gap (issue #105, audit X13): unlike the native group opens,
    // virtual boundary preparation has no wall-clock deadline of its own —
    // the provider contract (`VirtualBoundaryProvider`) requires honoring
    // cancellation, and the Windows VAD provider's control IO carries its
    // own 5 s per-operation bound, but nothing bounds the whole pass. No
    // hang mode is known outside those bounded control operations (the
    // remaining work is in-memory bookkeeping and thread spawn), and
    // imposing a deadline would change the public provider trait and the
    // provider's shared-state locking discipline. Recorded here instead of
    // restructured; revisit only if a hang is observed.
    let mut sessions = VirtualSessions::default();
    let mut sinks = Vec::new();
    let mut observations = Vec::new();
    let config = request.project.processing;
    for (&node, config_node) in &request.project.nodes {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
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
        let provider = provider.expect("virtual provider validated before resource preparation");
        let boundary = VirtualBoundaryRequest {
            endpoint_id,
            channels,
            engine_sample_rate: rate,
            max_block_frames: config.engine.max_block_frames,
            audio_byte_budget: config.audio_byte_budget,
            owner_generation: request.owner_generation,
        };
        let probe = if playback {
            let (source, probe) = bind_playback_source(provider, boundary, cancel, &mut sessions)?;
            bindings.bind_source(node, source).map_err(unsupported)?;
            probe
        } else {
            let (sink, probe) = bind_microphone_sink(provider, boundary, cancel, &mut sessions)?;
            bindings.bind_sink(node, sink).map_err(unsupported)?;
            sinks.push(node);
            probe
        };
        observations.push(virtual_observation(
            node,
            endpoint_id,
            playback,
            device,
            channels,
            Arc::new(Counters::for_virtual(probe)),
        ));
    }
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    Ok((sessions, sinks, observations))
}

pub(super) type VirtualObservation = (ProfessionalStreamObservation, Arc<Counters>);

fn virtual_observation(
    node: NodeId,
    endpoint_id: VirtualEndpointId,
    input: bool,
    requested: DeviceOptions,
    channels: usize,
    counters: Arc<Counters>,
) -> VirtualObservation {
    (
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
        },
        counters,
    )
}
