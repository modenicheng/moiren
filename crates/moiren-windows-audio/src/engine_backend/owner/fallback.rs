use super::{EngineSlot, RunState, Timeline, Transport, Worker, unsupported};
use crate::{
    Activation, ActivationGate, StopSignal,
    virtual_owner::{ClockSchedule, ClockWake, VirtualClockFactory, VirtualRealtimeClock},
};
use moiren_engine::{
    host::{BackendError, UnsupportedKind},
    runtime::Engine,
    sample::ProcessingSample,
};
use moiren_threads::{ThreadClass, register_thread};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub(super) struct Fallback {
    gate: ActivationGate,
    stop: StopSignal,
}

impl Fallback {
    pub(super) fn activate(&self) -> Result<(), BackendError> {
        self.gate
            .activate()
            .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))
    }

    pub(super) fn stop(&self) {
        let _ = self.stop.request_stop();
    }
}

pub(in super::super) fn prepare<S: ProcessingSample>(
    transport: &mut Transport<S>,
    factory: &dyn VirtualClockFactory,
) -> Result<(), BackendError> {
    let stop =
        StopSignal::new().map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
    let gate = ActivationGate::new(stop.clone())
        .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
    let mut clock = factory.prepare(stop.clone())?;
    let state = transport.state.clone();
    let slot = transport.slot.clone();
    let timeline = transport.timeline.clone();
    let fence: Arc<AtomicBool> = Arc::default();
    let worker_fence = fence.clone();
    state
        .fallback
        .set(Fallback {
            gate: gate.clone(),
            stop,
        })
        .map_err(|_| BackendError::Failed("duplicate master fallback".into()))?;
    const NAME: &str = "moiren-professional-fallback";
    let registration = register_thread(NAME, ThreadClass::Rt);
    let handle = thread::Builder::new()
        .name(NAME.into())
        .spawn(move || {
            registration.enter();
            let _mmcss = crate::win32_raii::Mmcss::audio();
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                if gate
                    .wait()
                    .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?
                    == Activation::Start
                {
                    drive(&state, &slot, &timeline, &mut *clock)?;
                }
                Ok(())
            }))
            .unwrap_or(Err(BackendError::WorkerPanicked));
            if let Err(error) = outcome
                && !worker_fence.load(Ordering::Acquire)
            {
                state.fail(error);
            }
        })
        .map_err(|error| BackendError::Failed(error.to_string()))?;
    transport.standby = Some(Worker {
        handle: Some(handle),
        started: Arc::new(AtomicBool::new(true)),
        fence,
    });
    Ok(())
}

fn drive<S: ProcessingSample>(
    state: &RunState,
    slot: &EngineSlot<S>,
    timeline: &Timeline,
    clock: &mut dyn VirtualRealtimeClock,
) -> Result<(), BackendError> {
    let mut engine = slot
        .take()
        .ok_or_else(|| BackendError::Failed("master fallback activated without Engine".into()))?;
    let result = catch_unwind(AssertUnwindSafe(|| {
        render(&mut engine, clock, timeline, &state.stop)
    }))
    .unwrap_or(Err(BackendError::WorkerPanicked));
    slot.put(engine);
    result
}

fn render<S: ProcessingSample>(
    engine: &mut Engine<S>,
    clock: &mut dyn VirtualRealtimeClock,
    timeline: &Timeline,
    stop: &AtomicBool,
) -> Result<(), BackendError> {
    let origin = clock.now_ticks()?;
    let mut schedule = ClockSchedule::new(
        clock.frequency(),
        engine.config().max_block_frames,
        engine.config().processing_sr as u64,
        origin,
    )
    .map_err(|error| BackendError::Failed(error.to_string()))?;
    while !stop.load(Ordering::Acquire) {
        let now = clock.now_ticks()?;
        let remaining = schedule
            .remaining_ticks(now)
            .map_err(|error| BackendError::Failed(error.to_string()))?;
        if remaining > 0 {
            if clock.wait_ticks(remaining)? == ClockWake::Stopped {
                return if stop.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(BackendError::Failed("master fallback clock stopped".into()))
                };
            }
        } else if let Some(tick) = schedule
            .due(now)
            .map_err(|error| BackendError::Failed(error.to_string()))?
        {
            engine
                .render(tick.frames)
                .map_err(|error| BackendError::Failed(error.to_string()))?;
            timeline.publish(engine);
        }
    }
    Ok(())
}
