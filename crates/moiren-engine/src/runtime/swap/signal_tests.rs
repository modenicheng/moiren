use super::*;
use crate::{
    buffer::{BufferSlotLayout, PortAccess, ProcessIo},
    control::{ProcessParameters, parameter_channel},
};
use moiren_signal::{
    BlockInit, Bus, ErasedBinding, HostControl, LatestValue, PreparedPublisher, PublishError,
};

struct ManifestSource(Box<[ErasedBinding]>);
impl RtProcessor<f64> for ManifestSource {
    fn role(&self) -> ProcessorRole {
        ProcessorRole::Source
    }
    fn validate_io(&self, _: &PreparedIo) -> Result<(), ProcessorError> {
        Ok(())
    }
    fn signal_bindings(&self) -> &[ErasedBinding] {
        &self.0
    }
    fn process(
        &mut self,
        _: &ProcessContext,
        _: ProcessIo<'_, f64>,
        _: ProcessParameters<'_>,
        _: ProcessSignals<'_>,
    ) {
    }
}

// Integration tests keep the parameterized twin of this scaffolding in
// `tests/common/mod.rs::test_engine`; this copy stays because embedded
// `#[cfg(test)]` modules cannot import from the test binaries.
fn engine(host: &HostControl, bindings: Vec<ErasedBinding>, revision: u64, id: u64) -> Engine<f64> {
    let resources = RtResources::new(vec![ProcessorInstance::new(
        ProcessorId(id),
        ManifestSource(bindings.into_boxed_slice()),
    )])
    .unwrap();
    let (_, parameters) = parameter_channel(vec![], revision, 3, 4, 1024).unwrap();
    let arena = BufferArena::new(
        &[BufferSlotLayout {
            channels: 1,
            capacity_frames: 8,
        }],
        4096,
    )
    .unwrap();
    let io = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: arena.slot(0).unwrap(),
        }])
        .unwrap();
    let plan = ExecutionPlan::prepare_with_signals(
        arena,
        vec![OpSpec {
            processor: ProcessorId(id),
            io,
        }],
        &resources,
        &parameters,
        EngineConfig {
            processing_sr: 48000.0,
            max_block_frames: 8,
            max_events_per_block: 8,
        },
        host,
    )
    .unwrap();
    Engine::new(plan, resources, parameters).unwrap()
}

#[test]
fn c3_rejected_update_moves_out_of_candidate_into_retirement() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("retired-update", 0_u64).unwrap();
    let (control, host) = bus.create_host(1).unwrap();
    let publisher = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut active = engine(&control, vec![publisher.erase()], 1, 10);
    active.attach_signal_host(host).unwrap();
    let mut plans = active.enable_plan_switching(1).unwrap();
    let candidate = PreparedPlan::new(engine(&control, vec![publisher.erase()], 2, 20)).unwrap();
    plans.publish(candidate).unwrap();
    plans.cancel_pending();
    active.render(1).unwrap();
    let retired = plans.poll_retired().unwrap();
    assert_eq!(
        retired.outcome(),
        RetireOutcome::Rejected(PlanSwapError::Cancelled)
    );
    assert!(retired.plan.engine.plan.signal_update.is_none());
    assert!(retired._prepared_signals.is_some());
    drop(retired);
    let basis = active.plan_snapshot();
    let stale = PreparedPlan::new(engine(&control, vec![publisher.erase()], 4, 40)).unwrap();
    plans
        .publish(PreparedPlan::new(engine(&control, vec![publisher.erase()], 3, 30)).unwrap())
        .unwrap();
    active.render(1).unwrap();
    drop(plans.poll_retired().unwrap());
    let check = |retired: RetiredPlan<f64>, reason| {
        assert_eq!(retired.outcome(), RetireOutcome::Rejected(reason));
        assert!(retired.plan.engine.plan.signal_update.is_none());
        assert!(retired._prepared_signals.is_some());
    };
    plans.publish(stale).unwrap();
    active.render(1).unwrap();
    check(
        plans.poll_retired().unwrap(),
        PlanSwapError::SignalActivation(moiren_signal::ActivateError::StaleBasis),
    );
    let stale = PreparedPlan::new(engine(&control, vec![publisher.erase()], 5, 50))
        .unwrap()
        .with_reuse(
            &basis,
            &[ProcessorReuse {
                old: ProcessorId(10),
                new: ProcessorId(50),
            }],
        )
        .unwrap();
    plans.publish(stale).unwrap();
    active.render(1).unwrap();
    check(plans.poll_retired().unwrap(), PlanSwapError::StaleBasis);
    let other = bus
        .register_latest_value("retired-update/foreign", 0_u64)
        .unwrap();
    let (foreign_control, _foreign_host) = bus.create_host(1).unwrap();
    let foreign = foreign_control
        .prepare(&other, foreign_control.new_binding().unwrap())
        .unwrap();
    plans
        .publish(PreparedPlan::new(engine(&foreign_control, vec![foreign.erase()], 6, 60)).unwrap())
        .unwrap();
    active.render(1).unwrap();
    check(
        plans.poll_retired().unwrap(),
        PlanSwapError::SignalActivation(moiren_signal::ActivateError::ForeignHost),
    );
    assert_eq!(active.revision(), 3);
}

#[test]
fn c3_old_operation_table_is_inactive_but_retained_handle_has_actual_new_authority() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("authority", 0_u64).unwrap();
    let _reader = bus.subscribe(&topic, Default::default()).unwrap();
    let (control, host) = bus.create_host(2).unwrap();
    let original: PreparedPublisher<LatestValue<u64>> = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut active = engine(&control, vec![original.erase()], 1, 10);
    active.attach_signal_host(host).unwrap();
    let old = active.plan.ops[0]
        .signals
        .as_ref()
        .unwrap()
        .for_operation(&[original.erase()])
        .unwrap();
    let basis = active.plan_snapshot();
    let disposable = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut plans = active.enable_plan_switching(1).unwrap();
    let candidate = PreparedPlan::new(engine(&control, vec![disposable.erase()], 2, 20))
        .unwrap()
        .with_reuse(
            &basis,
            &[ProcessorReuse {
                old: ProcessorId(10),
                new: ProcessorId(20),
            }],
        )
        .unwrap();
    assert_eq!(
        candidate.snapshot().0.processors[0].signals[0].key(),
        original.erase().key()
    );
    assert_ne!(
        candidate.snapshot().0.processors[0].signals[0].key(),
        disposable.erase().key()
    );
    let handle = original.handle();
    active.render(1).unwrap();
    let generation = active
        .signal_host
        .as_mut()
        .unwrap()
        .scope(&old)
        .demand(&handle)
        .unwrap()
        .generation;
    plans.publish(candidate).unwrap();
    active.render(1).unwrap();
    let host = active.signal_host.as_mut().unwrap();
    assert_eq!(
        host.scope(&old).publish(&handle, 11),
        Err(PublishError::InactiveBinding)
    );
    let mut scope = host.scope(active.plan.ops[0].signals.as_ref().unwrap());
    assert_eq!(scope.demand(&handle).unwrap().generation, generation);
    assert!(matches!(
        scope.publish(&handle, 12),
        Ok(moiren_signal::PublishOutcome::Published(_))
    ));
    assert_eq!(
        scope.publish(&disposable.handle(), 13),
        Err(PublishError::InactiveBinding)
    );
}

#[test]
fn c3_reuse_checks_actual_topic_type_mode_capacity_and_binding_count() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus
        .register_latest_block(
            "schema/original",
            BlockInit {
                header: 0_u64,
                element: 0_f32,
                capacity: 2,
            },
        )
        .unwrap();
    let other_topic = bus
        .register_latest_block(
            "schema/other",
            BlockInit {
                header: 0_u64,
                element: 0_f32,
                capacity: 2,
            },
        )
        .unwrap();
    let other_type = bus
        .register_latest_block(
            "schema/type",
            BlockInit {
                header: 0_u64,
                element: 0_f64,
                capacity: 2,
            },
        )
        .unwrap();
    let other_mode = bus
        .register_stream_block(
            "schema/mode",
            BlockInit {
                header: 0_u64,
                element: 0_f32,
                capacity: 2,
            },
            4,
        )
        .unwrap();
    let other_capacity = bus
        .register_latest_block(
            "schema/capacity",
            BlockInit {
                header: 0_u64,
                element: 0_f32,
                capacity: 3,
            },
        )
        .unwrap();
    let (control, _host) = bus.create_host(8).unwrap();
    let original = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let active = engine(&control, vec![original.erase()], 1, 10);
    let basis = active.plan_snapshot();
    let different = [
        control
            .prepare(&other_topic, control.new_binding().unwrap())
            .unwrap()
            .erase(),
        control
            .prepare(&other_type, control.new_binding().unwrap())
            .unwrap()
            .erase(),
        control
            .prepare(&other_mode, control.new_binding().unwrap())
            .unwrap()
            .erase(),
        control
            .prepare(&other_capacity, control.new_binding().unwrap())
            .unwrap()
            .erase(),
    ];
    for binding in different {
        let candidate = PreparedPlan::new(engine(&control, vec![binding], 2, 20)).unwrap();
        assert!(matches!(
            candidate.with_reuse(
                &basis,
                &[ProcessorReuse {
                    old: ProcessorId(10),
                    new: ProcessorId(20)
                }]
            ),
            Err(PlanSwapError::IncompatibleSignals)
        ));
    }
    let candidate = PreparedPlan::new(engine(&control, vec![], 2, 20)).unwrap();
    assert!(matches!(
        candidate.with_reuse(
            &basis,
            &[ProcessorReuse {
                old: ProcessorId(10),
                new: ProcessorId(20)
            }]
        ),
        Err(PlanSwapError::IncompatibleSignals)
    ));
}

#[test]
fn c3_empty_update_clears_permissions_and_leases_retire_off_rt() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("empty-update", 0_u64).unwrap();
    let (control, host) = bus.create_host(2).unwrap();
    let publisher = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut active = engine(&control, vec![publisher.erase()], 1, 10);
    active.attach_signal_host(host).unwrap();
    let basis = active.plan_snapshot();
    let mut plans = active.enable_plan_switching(1).unwrap();
    plans
        .publish(PreparedPlan::new(engine(&control, vec![], 2, 20)).unwrap())
        .unwrap();
    active.render(1).unwrap();
    assert_eq!(
        topic.status().publisher,
        moiren_signal::PublisherStatus::NoPublisher
    );
    assert_eq!(
        bus.unregister(&topic),
        Err(moiren_signal::UnregisterError::Busy)
    );
    let retired = plans.poll_retired().unwrap();
    drop(publisher);
    drop(retired);
    assert_eq!(
        bus.unregister(&topic),
        Err(moiren_signal::UnregisterError::Busy)
    );
    drop(basis);
    bus.unregister(&topic).unwrap();
}
