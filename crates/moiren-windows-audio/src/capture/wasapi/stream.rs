//! Native service/bridge lifecycle shared by physical and virtual capture.
use super::{
    Startup, Wake, api, handle, packet::transfer_packet, preparation::CapturePreparation,
    wait_target,
};
use crate::{
    Activation, ActivationGate, SessionDuration,
    capture::{CaptureError, CaptureReport, CaptureSource, CaptureStatus},
    latency::{CallbackObservation, LatencyRecorder, TelemetryMode, clock::QpcClock},
    win32_raii::{Mmcss, Streaming},
};
use std::{
    os::windows::io::OwnedHandle,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{E_NOTIMPL, HANDLE},
    Media::Audio::{IAudioCaptureClient, IAudioClient},
    System::Threading::SetEvent,
};

pub(crate) struct StreamInput<'a> {
    pub client: &'a IAudioClient,
    pub audio: HANDLE,
    pub target: Option<HANDLE>,
    pub stop: &'a OwnedHandle,
    pub duration: SessionDuration,
    pub latency_telemetry: TelemetryMode,
    pub gate: &'a ActivationGate,
    pub started: &'a AtomicBool,
    pub sample_rate: u32,
    pub channels: usize,
    #[cfg(debug_assertions)]
    pub debug: Option<&'a mut crate::capture::process_debug::ProcessCaptureDebug>,
}
pub(crate) fn run(
    input: StreamInput<'_>,
    sender: &SyncSender<Result<Startup, CaptureError>>,
    report: &mut CaptureReport,
) -> Result<CaptureStatus, CaptureError> {
    run_prepared(
        input,
        &CapturePreparation::Immediate(sender.clone()),
        report,
    )
}
pub(super) fn run_prepared(
    input: StreamInput<'_>,
    preparation: &CapturePreparation,
    report: &mut CaptureReport,
) -> Result<CaptureStatus, CaptureError> {
    // SAFETY: The initialized client is owned by this thread.
    let size = unsafe { input.client.GetBufferSize() };
    let (capacity, packet_limit) = capture_buffer(size, report.source, input.channels)?;
    report.buffer_frames = capacity;
    report.stream_latency_100ns = unsafe { input.client.GetStreamLatency() }.ok();
    let mut telemetry = LatencyRecorder::new(input.latency_telemetry);
    let clock = QpcClock::prepare(input.latency_telemetry);
    #[cfg(debug_assertions)]
    let mut debug = input.debug;
    #[cfg(debug_assertions)]
    let debug_clock = clock.or_else(|| debug.as_ref().and_then(|_| QpcClock::new()));
    report.sample_rate = Some(input.sample_rate);
    report.channels = Some(input.channels);
    let capture: IAudioCaptureClient =
        api("GetService(capture)", unsafe { input.client.GetService() })?;
    // Check stop/target again after preparation, before Start or publishing source.
    match wait_target(handle(input.stop), input.audio, input.target, 0)? {
        Wake::Stop => return Err(CaptureError::Cancelled),
        Wake::TargetExited => return Err(CaptureError::TargetExited),
        Wake::Audio | Wake::Timeout => {}
    }
    let (mut ingress, observer) =
        preparation.prepare(input.sample_rate, input.channels, capacity, clock)?;
    #[cfg(debug_assertions)]
    if let Some(debug) = debug.as_deref_mut() {
        debug.bridge = Some(observer);
    }
    #[cfg(not(debug_assertions))]
    drop(observer);
    let activation = input.gate.wait_with_target(input.target)?;
    // A process can exit during preparation. Stop still wins over that exit.
    match wait_target(handle(input.stop), input.audio, input.target, 0)? {
        Wake::Stop => return Ok(CaptureStatus::Stopped),
        Wake::TargetExited => return Ok(CaptureStatus::TargetExited),
        Wake::Audio | Wake::Timeout => {}
    }
    if activation == Activation::Cancelled {
        return Ok(CaptureStatus::Stopped);
    }
    let _mmcss = match Mmcss::audio_detailed() {
        Ok(mmcss) => {
            report.mmcss_registered = true;
            Some(mmcss)
        }
        Err(error) => {
            report.mmcss_hresult = Some(error.code().0);
            None
        }
    };
    let mut streaming = api("Start(capture)", Streaming::start(input.client))?;
    report.stream_started = true;
    input.started.store(true, Ordering::Release);
    let started = Instant::now();
    let result = (|| {
        while input.duration.remaining(started.elapsed()) != Some(Duration::ZERO) {
            match wait_target(
                handle(input.stop),
                input.audio,
                input.target,
                input.duration.timeout_ms(started.elapsed()),
            )? {
                Wake::Stop => return Ok(CaptureStatus::Stopped),
                Wake::TargetExited => return Ok(CaptureStatus::TargetExited),
                Wake::Timeout => {
                    report.timeout_wakes += 1;
                    continue;
                }
                Wake::Audio => report.audio_wakes += 1,
            }
            let wake_qpc_100ns = clock.as_ref().and_then(QpcClock::now);
            #[cfg(debug_assertions)]
            if let Some(debug) = debug.as_deref_mut() {
                debug.record_wake(if clock.is_some() {
                    wake_qpc_100ns
                } else {
                    debug_clock.as_ref().and_then(QpcClock::now)
                });
            }
            let mut native_frames = 0u64;
            let mut accepted_frames = 0u64;
            // Stop and process-exit checks also bound a continuously busy producer.
            while input.duration.remaining(started.elapsed()) != Some(Duration::ZERO) {
                match wait_target(handle(input.stop), input.audio, input.target, 0)? {
                    Wake::Stop => return Ok(CaptureStatus::Stopped),
                    Wake::TargetExited => return Ok(CaptureStatus::TargetExited),
                    Wake::Audio | Wake::Timeout => {}
                }
                if api("GetNextPacketSize(capture)", unsafe {
                    capture.GetNextPacketSize()
                })? == 0
                {
                    break;
                }
                let transfer = transfer_packet(&capture, packet_limit, &mut ingress)?;
                if transfer.native_frames == 0 {
                    break;
                }
                #[cfg(debug_assertions)]
                if let Some(debug) = debug.as_deref_mut() {
                    debug.record_packet(transfer.native_frames, transfer.flags, transfer.qpc_100ns);
                }
                native_frames = native_frames.saturating_add(u64::from(transfer.native_frames));
                accepted_frames = accepted_frames.saturating_add(transfer.accepted_frames as u64);
                report.packets += 1;
            }
            telemetry.record(CallbackObservation {
                wake_qpc_100ns,
                completed_qpc_100ns: clock.as_ref().and_then(QpcClock::now),
                demand_frames: native_frames,
                padding_before_frames: None,
                submitted_frames: accepted_frames,
            });
        }
        Ok(CaptureStatus::Completed)
    })();
    report.elapsed_seconds = started.elapsed().as_secs_f64();
    // Wake peer before retiring producer or releasing COM, including target exit.
    let peer_stop = api("SetEvent(capture peer stop)", unsafe {
        SetEvent(handle(input.stop))
    });
    let stopped = streaming.stop();
    report.latency = telemetry.snapshot();
    report.stop_succeeded = stopped.is_ok();
    report.stop_hresult = stopped.as_ref().err().map(|e| e.code().0);
    match result {
        Err(error) => Err(error),
        Ok(status) => {
            peer_stop?;
            api("Stop(capture)", stopped)?;
            Ok(status)
        }
    }
}

pub(crate) fn capture_buffer(
    size: windows::core::Result<u32>,
    source: CaptureSource,
    channels: usize,
) -> Result<(Option<u32>, u32), CaptureError> {
    let packet_budget = (8 * 1024 * 1024)
        / u32::try_from(channels)
            .ok()
            .and_then(|channels| channels.checked_mul(4))
            .filter(|&bytes| bytes > 0)
            .ok_or(CaptureError::BufferBudget)?;
    match size {
        Ok(size) if (1..=packet_budget).contains(&size) => Ok((Some(size), size)),
        Ok(_) => Err(CaptureError::BufferBudget),
        // This is a safety bound for borrowing packets, with no implication
        // for native capacity, scheduling period, or software queue size.
        Err(error) if source == CaptureSource::ProcessLoopback && error.code() == E_NOTIMPL => {
            Ok((None, packet_budget))
        }
        Err(error) => api("GetBufferSize(capture)", Err(error)),
    }
}

pub(crate) fn finish(
    result: Result<CaptureStatus, CaptureError>,
    stop: &OwnedHandle,
    sender: &SyncSender<Result<Startup, CaptureError>>,
    mut report: CaptureReport,
) -> CaptureReport {
    // Called after owner-local COM has dropped; setup failures cancel peers too.
    let _ = unsafe { SetEvent(handle(stop)) };
    match result {
        Ok(status) => report.status = status,
        Err(error) => {
            if error == CaptureError::TargetExited {
                report.status = CaptureStatus::TargetExited;
            }
            report.failure = Some(error.to_string());
            let _ = sender.try_send(Err(error));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::E_FAIL;

    #[test]
    fn process_capture_uses_reported_capacity_or_a_separate_safety_limit() {
        let source = CaptureSource::ProcessLoopback;
        assert_eq!(capture_buffer(Ok(480), source, 2), Ok((Some(480), 480)));
        assert_eq!(
            capture_buffer(Err(E_NOTIMPL.into()), source, 2),
            Ok((None, 1_048_576))
        );
        assert_eq!(
            capture_buffer(Ok(0), source, 2),
            Err(CaptureError::BufferBudget)
        );
        assert_eq!(
            capture_buffer(Ok(1_048_577), source, 2),
            Err(CaptureError::BufferBudget)
        );
        assert!(matches!(
            capture_buffer(Err(E_FAIL.into()), source, 2),
            Err(CaptureError::Api { hresult, .. }) if hresult == E_FAIL.0
        ));
    }
}
