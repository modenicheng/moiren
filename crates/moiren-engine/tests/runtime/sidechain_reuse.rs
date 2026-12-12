//! S2-2 reuse relaxation: a processor that opts into dynamic sidechain IO
//! migrates across a plan swap when only auxiliary inputs change, while the
//! main port layout, the default-off contract, and the identical-IO fast
//! path stay exactly as before.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use super::allocation::track_heap;
use super::common;
use moiren_core::protocol::ProcessorId;
use moiren_engine::{
    buffer::{IoMode, PreparedIo, ProcessIo},
    control::ProcessParameters,
    processor::{ProcessContext, ProcessorError, ProcessorRole, RtProcessor},
    runtime::{Engine, PlanSwapError, PreparedPlan, ProcessorReuse, RetireOutcome},
    sample::ProcessingSample,
    signal::ProcessSignals,
};

const EPOCH: u64 = 3;
const REV_OLD: u64 = 7;
const REV_NEW: u64 = 8;
const OLD: ProcessorId = ProcessorId(2);
const NEW: ProcessorId = ProcessorId(3);

/// Control-side readout of the live probe instance: total rendered frames and
/// the current sample counter, observed through atomics without touching
/// engine internals.
struct ProbeState {
    frames: AtomicU64,
    count_bits: AtomicU64,
}
impl ProbeState {
    fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }
    fn count(&self) -> f64 {
        f64::from_bits(self.count_bits.load(Ordering::Relaxed))
    }
}

/// Transform double whose internal state is a sample counter mirrored into a
/// shared atomic handle, so the test can tell a migrated instance from a
/// rebuilt one. `dynamic` flips
/// [`RtProcessor::supports_dynamic_sidechain_io`]; `validate_io` accepts
/// one-in/one-out at equal main width plus at most one auxiliary sidechain
/// input of any nonzero width.
struct SidechainProbe {
    dynamic: bool,
    count: f64,
    handle: Arc<ProbeState>,
}

impl SidechainProbe {
    fn new(dynamic: bool) -> (Self, Arc<ProbeState>) {
        let handle = Arc::new(ProbeState {
            frames: AtomicU64::new(0),
            count_bits: AtomicU64::new(0.0_f64.to_bits()),
        });
        (
            Self {
                dynamic,
                count: 0.0,
                handle: Arc::clone(&handle),
            },
            handle,
        )
    }
}

impl RtProcessor<f64> for SidechainProbe {
    fn role(&self) -> ProcessorRole {
        ProcessorRole::Transform
    }
    fn supports_dynamic_sidechain_io(&self) -> bool {
        self.dynamic
    }
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        let main = io.mode() == IoMode::Separate
            && io.output_count() == 1
            && io.input_channels(0) == io.output_channels(0);
        let auxiliary = match io.input_count() {
            1 => true,
            2 => io.input_channels(1).is_some_and(|channels| channels >= 1),
            _ => false,
        };
        if main && auxiliary {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }
    fn process(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, f64>,
        _: ProcessParameters<'_>,
        _: ProcessSignals<'_>,
    ) {
        let ProcessIo::Separate {
            inputs,
            mut outputs,
        } = io
        else {
            panic!("the probe prepares separate IO only");
        };
        let input = inputs.get(0).expect("validated main input");
        let mut output = outputs.get_mut(0).expect("validated main output");
        for frame in 0..ctx.frames {
            self.count += 1.0;
            output.channel_mut(0)[frame] =
                ProcessingSample::from_f64(self.count + input.channel(0)[frame]);
        }
        self.handle
            .frames
            .fetch_add(ctx.frames as u64, Ordering::Relaxed);
        self.handle
            .count_bits
            .store(self.count.to_bits(), Ordering::Relaxed);
    }
}

fn probe_engine(
    id: ProcessorId,
    dynamic: bool,
    revision: u64,
    io: common::TestIo,
) -> (Engine<f64>, Arc<ProbeState>) {
    let (probe, handle) = SidechainProbe::new(dynamic);
    let engine = common::test_engine(
        (id, probe),
        vec![],
        revision,
        EPOCH,
        4,
        common::engine_config(),
        io,
        None,
    );
    (engine, handle)
}

/// Renders `frames` on `active` and requires the render to stay heap-neutral.
fn render_neutral(active: &mut Engine<f64>, frames: usize) {
    let (result, heap) = track_heap(|| active.render(frames));
    result.unwrap();
    assert_eq!(heap, (0, 0, 0));
}

#[test]
fn dynamic_sidechain_plug_migrates_state_without_rebuild_or_heap_traffic() {
    let (mut active, old_probe) =
        probe_engine(OLD, true, REV_OLD, common::TestIo::SeparateReadWrite);
    let (candidate, new_probe) = probe_engine(
        NEW,
        true,
        REV_NEW,
        common::TestIo::SeparateSidechain { main: 1, side: 2 },
    );
    let basis = active.plan_snapshot();
    let mut plans = active.enable_plan_switching(1).unwrap();
    render_neutral(&mut active, 8);
    render_neutral(&mut active, 8);
    assert_eq!(old_probe.frames(), 16);
    assert_eq!(old_probe.count(), 16.0);
    let migrated = PreparedPlan::new(candidate)
        .unwrap()
        .with_reuse(&basis, &[ProcessorReuse { old: OLD, new: NEW }])
        .unwrap();
    plans.publish(migrated).unwrap();
    render_neutral(&mut active, 8);
    assert_eq!(active.revision(), REV_NEW);
    assert!(matches!(
        plans.poll_retired().unwrap().outcome(),
        RetireOutcome::Replaced {
            active_revision: REV_NEW,
            ..
        }
    ));
    // The old instance kept rendering through the swap: its counter continued
    // instead of restarting, and the fresh candidate instance never rendered.
    assert_eq!(old_probe.frames(), 24);
    assert_eq!(old_probe.count(), 24.0);
    assert_eq!(new_probe.frames(), 0);
    assert_eq!(new_probe.count(), 0.0);
}

#[test]
fn static_processor_still_rejects_a_sidechain_replug_as_incompatible() {
    let (active, _) = probe_engine(OLD, false, REV_OLD, common::TestIo::SeparateReadWrite);
    let (candidate, _) = probe_engine(
        NEW,
        false,
        REV_NEW,
        common::TestIo::SeparateSidechain { main: 1, side: 2 },
    );
    let basis = active.plan_snapshot();
    assert!(matches!(
        PreparedPlan::new(candidate)
            .unwrap()
            .with_reuse(&basis, &[ProcessorReuse { old: OLD, new: NEW }],),
        Err(PlanSwapError::IncompatibleProcessor)
    ));
}

#[test]
fn dynamic_sidechain_flag_still_requires_the_main_port_layout() {
    let (active, _) = probe_engine(OLD, true, REV_OLD, common::TestIo::SeparateReadWrite);
    // Main width 1 -> 2 (with a sidechain) passes the probe's validate_io but
    // moves input port 0 and the output table, so reuse must still be refused.
    let (candidate, _) = probe_engine(
        NEW,
        true,
        REV_NEW,
        common::TestIo::SeparateSidechain { main: 2, side: 1 },
    );
    let basis = active.plan_snapshot();
    assert!(matches!(
        PreparedPlan::new(candidate)
            .unwrap()
            .with_reuse(&basis, &[ProcessorReuse { old: OLD, new: NEW }],),
        Err(PlanSwapError::IncompatibleProcessor)
    ));
}

#[test]
fn dynamic_sidechain_flag_keeps_identical_io_reuse() {
    let (mut active, old_probe) = probe_engine(
        OLD,
        true,
        REV_OLD,
        common::TestIo::SeparateSidechain { main: 1, side: 2 },
    );
    let (candidate, new_probe) = probe_engine(
        NEW,
        true,
        REV_NEW,
        common::TestIo::SeparateSidechain { main: 1, side: 2 },
    );
    let basis = active.plan_snapshot();
    let mut plans = active.enable_plan_switching(1).unwrap();
    render_neutral(&mut active, 8);
    assert_eq!(old_probe.count(), 8.0);
    let migrated = PreparedPlan::new(candidate)
        .unwrap()
        .with_reuse(&basis, &[ProcessorReuse { old: OLD, new: NEW }])
        .unwrap();
    plans.publish(migrated).unwrap();
    render_neutral(&mut active, 8);
    assert!(matches!(
        plans.poll_retired().unwrap().outcome(),
        RetireOutcome::Replaced {
            active_revision: REV_NEW,
            ..
        }
    ));
    assert_eq!(old_probe.frames(), 16);
    assert_eq!(new_probe.frames(), 0);
}
