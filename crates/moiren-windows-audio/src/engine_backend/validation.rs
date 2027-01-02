//! Clock selection and native admission are independent of virtual IO intent.
use super::*;
use moiren_engine::host::UnsupportedKind;
use moiren_engine::node::UNBOUND_SOFTWARE_NAME;

/// Admission checks that run before endpoints are resolved. Returns the
/// processing rate; endpoint settings and the effective clock are handled separately.
pub(super) fn validate(request: &PrepareRequest<'_>) -> Result<u32, BackendError> {
    let project = request.project;
    project
        .validate()
        .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
    let mut virtual_ids = Vec::new();
    let mut io_count = 0;
    for config in project.nodes.values() {
        let (channels, device, virtual_id) = match config {
            NodeConfig::Input(input) => {
                if input.device.clock_role != ClockRole::Follower {
                    return Err(unsupported(
                        UnsupportedKind::InvalidRequest,
                        "inputs must follow the output master",
                    ));
                }
                if matches!(
                    &input.source,
                    InputSource::Software { name } if name == UNBOUND_SOFTWARE_NAME
                ) {
                    continue;
                }
                (
                    input.channels,
                    input.device,
                    match input.source {
                        InputSource::VirtualPlayback { endpoint_id } => Some(endpoint_id),
                        _ => None,
                    },
                )
            }
            NodeConfig::Output(output) => {
                let virtual_id = match &output.target {
                    OutputTarget::VirtualMicrophone { endpoint_id } => Some(*endpoint_id),
                    OutputTarget::Physical(_) => None,
                    OutputTarget::Software { name } if name == UNBOUND_SOFTWARE_NAME => {
                        if output.device.clock_role != ClockRole::Follower {
                            return Err(unsupported(
                                UnsupportedKind::InvalidRequest,
                                "unbound outputs must follow the project clock",
                            ));
                        }
                        continue;
                    }
                    _ => {
                        return Err(unsupported(
                            UnsupportedKind::InvalidRequest,
                            "professional outputs need physical or virtual targets",
                        ));
                    }
                };
                (output.channels, output.device, virtual_id)
            }
            _ => continue,
        };
        io_count += 1;
        if let Some(id) = virtual_id {
            if virtual_ids.contains(&id) {
                return Err(unsupported(
                    UnsupportedKind::InvalidRequest,
                    "duplicate virtual endpoint ownership",
                ));
            }
            virtual_ids.push(id);
            if !(1..=2).contains(&channels)
                || device.clock_role != ClockRole::Follower
                || device
                    .hardware_sample_rate
                    .is_some_and(|rate| rate != 48_000)
                || device.period_frames.is_some()
            {
                return Err(unsupported(
                    UnsupportedKind::InvalidRequest,
                    "virtual boundaries require 48kHz mono/stereo followers without a hardware period",
                ));
            }
            // Backend, encoding and mode describe physical devices. The virtual
            // carrier stays f32/48kHz even in f64 ASIO/Exclusive projects.
            continue;
        }
        if channels != 2 {
            return Err(unsupported(
                UnsupportedKind::InvalidRequest,
                "professional graph IO is stereo",
            ));
        }
    }
    let sr = project.processing.engine.processing_sr;
    if !SAMPLE_RATES.iter().any(|&rate| f64::from(rate) == sr) {
        return Err(unsupported(
            UnsupportedKind::SampleRate,
            "professional Engine rate must be 44100/48000/88200/96000 Hz",
        ));
    }
    if !(1..=4096).contains(&project.processing.engine.max_block_frames) {
        return Err(unsupported(
            UnsupportedKind::BufferShape,
            "professional Engine block must be 1..4096 frames",
        ));
    }
    if io_count > 64 {
        return Err(unsupported(
            UnsupportedKind::InvalidRequest,
            "professional backend allows at most 64 IO nodes",
        ));
    }
    Ok(sr as u32)
}

pub(super) fn validate_device(device: DeviceOptions) -> Result<(), BackendError> {
    if device
        .hardware_sample_rate
        .is_some_and(|rate| !SAMPLE_RATES.contains(&rate))
    {
        return Err(unsupported(
            UnsupportedKind::SampleRate,
            "unsupported requested native sample rate",
        ));
    }
    if let Some(frames) = device.period_frames {
        let frames = u32::try_from(frames)
            .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
        moiren_engine::audio_config::validate_stream_buffer(frames)
            .map_err(|error| unsupported(UnsupportedKind::BufferShape, error))?;
    }
    Ok(())
}

/// The graph names one master; preparation uses QPC if its stream could not be opened.
pub(super) fn requested_clock(request: &PrepareRequest<'_>) -> Result<ProjectClock, BackendError> {
    let mut physical_outputs = request
        .project
        .nodes
        .iter()
        .filter_map(|(&node, config)| match config {
            NodeConfig::Output(output) if matches!(output.target, OutputTarget::Physical(_)) => {
                Some((node, output.device.clock_role))
            }
            _ => None,
        })
        .peekable();
    if physical_outputs.peek().is_none() {
        return Ok(ProjectClock::VirtualRealtime);
    }
    let mut masters = physical_outputs.filter(|(_, role)| *role == ClockRole::Master);
    match (masters.next(), masters.next()) {
        (Some((node, _)), None) => Ok(ProjectClock::Physical(node)),
        _ => Err(unsupported(
            UnsupportedKind::InvalidRequest,
            "professional backend needs exactly one physical output master",
        )),
    }
}
