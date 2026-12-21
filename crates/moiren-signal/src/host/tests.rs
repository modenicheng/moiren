use super::*;
use crate::{Bus, BusConfig, PublishOutcome, UnregisterError, test_alloc as allocator};

#[test]
fn c3_actual_tables_and_endpoint_drop_probes_are_destroyed_on_control() {
    use std::{
        sync::{Arc, atomic::AtomicUsize},
        thread,
    };
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("drop-probe", 0_u64).unwrap();
    let (control, mut host) = bus.create_host(1).unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let wrong_thread = Arc::new(AtomicBool::new(false));
    let probe = || DropProbe {
        owner: thread::current().id(),
        drops: Arc::clone(&drops),
        wrong_thread: Arc::clone(&wrong_thread),
    };
    topic
        .state
        .cell
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .set_drop_probe(probe());
    let original = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut first = control.prepare_update(&[original.erase()]).unwrap();
    first.table.as_mut().unwrap()._drop_probe = Some(probe());
    drop(host.activate(first).unwrap());
    let candidate = control
        .prepare(&topic, control.new_binding().unwrap())
        .unwrap();
    let mut update = control.prepare_update(&[candidate.erase()]).unwrap();
    update.table.as_mut().unwrap()._drop_probe = Some(probe());
    let mut cancelled = control.prepare_update(&[original.erase()]).unwrap();
    cancelled.table.as_mut().unwrap()._drop_probe = Some(probe());
    let mut stale = control.prepare_update(&[original.erase()]).unwrap();
    stale.table.as_mut().unwrap()._drop_probe = Some(probe());
    let foreign_topic = bus
        .register_latest_value("drop-probe/foreign", 0_u64)
        .unwrap();
    let (foreign_control, foreign_host) = bus.create_host(1).unwrap();
    let foreign_publisher = foreign_control
        .prepare(&foreign_topic, foreign_control.new_binding().unwrap())
        .unwrap();
    let mut foreign = foreign_control
        .prepare_update(&[foreign_publisher.erase()])
        .unwrap();
    foreign.table.as_mut().unwrap()._drop_probe = Some(probe());
    let worker = thread::spawn(move || {
        let mut retired = None;
        assert_eq!(
            allocator::measure(|| {
                retired = Some(host.activation(&mut update).unwrap().commit());
                assert_eq!(
                    host.activation(&mut stale).err(),
                    Some(ActivateError::StaleBasis)
                );
                assert_eq!(
                    host.activation(&mut foreign).err(),
                    Some(ActivateError::ForeignHost)
                );
            }),
            allocator::Counts::default()
        );
        (host, update, retired.unwrap(), [cancelled, stale, foreign])
    });
    let (host, update, retired, rejected) = worker.join().unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(rejected);
    assert_eq!(drops.load(Ordering::Relaxed), 3);
    drop(retired);
    assert_eq!(drops.load(Ordering::Relaxed), 4);
    drop((host, update));
    assert_eq!(drops.load(Ordering::Relaxed), 5);
    drop((original, candidate, control));
    bus.unregister(&topic).unwrap();
    assert_eq!(drops.load(Ordering::Relaxed), 6);
    drop((foreign_publisher, foreign_host, foreign_control));
    bus.unregister(&foreign_topic).unwrap();
    assert!(!wrong_thread.load(Ordering::Relaxed));
}

#[test]
fn failed_new_slot_preparation_allocates_nothing_and_keeps_all_ownership() {
    let mut measure = Bus::new(Default::default()).unwrap();
    measure.register_latest_value("value", 0_u32).unwrap();
    let (_control, _host) = measure.create_host(1).unwrap();
    let owner_bytes =
        budget::arc_layout::<BindingOwner>().unwrap().size() + budget::reservation_bytes().unwrap();
    let mut bus = Bus::new(BusConfig {
        byte_budget: measure.budget_used() + owner_bytes,
        ..Default::default()
    })
    .unwrap();
    let topic = bus.register_latest_value("value", 0_u32).unwrap();
    let (control, _host) = bus.create_host(1).unwrap();
    let key = control.new_binding().unwrap();
    let before = bus.budget_used();
    assert_eq!(
        allocator::measure(|| {
            assert!(matches!(
                control.prepare(&topic, key),
                Err(HostError::BudgetExceeded)
            ));
        }),
        allocator::Counts::default()
    );
    assert_eq!(bus.budget_used(), before);
    assert_eq!(topic.state.host_owner.load(Ordering::Acquire), 0);
    assert_eq!(*topic.state.gate.lock().unwrap(), 0);
    bus.unregister(&topic).unwrap();
}

#[test]
fn stable_actual_cell_and_sequence_survive_updates_and_stopped_rebind() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("value", 0_u32).unwrap();
    let mut subscriber = bus.subscribe(&topic, Default::default()).unwrap();
    let (control, mut host) = bus.create_host(1).unwrap();
    let key = control.new_binding().unwrap();
    let first = control.prepare(&topic, key).unwrap();
    let pointer = first.handle().pointer;
    let update = control.prepare_update(&[first.erase()]).unwrap();
    let op = update.op_bindings(key).unwrap();
    drop(host.activate(update).unwrap());
    host.begin_block();
    host.scope(&op).publish(&first.handle(), 1).unwrap();
    let next_key = control.new_binding().unwrap();
    let next = control.prepare(&topic, next_key).unwrap();
    assert!(pointer == next.handle().pointer);
    let update = control.prepare_update(&[next.erase()]).unwrap();
    let next_op = update.op_bindings(next_key).unwrap();
    drop(host.activate(update).unwrap());
    assert!(
        matches!(host.scope(&next_op).publish(&next.handle(), 2).unwrap(), PublishOutcome::Published(meta) if meta.sequence == 2)
    );
    bus.pump(crate::PumpBudget {
        topic_checks: 1024,
        deliveries: 32,
        copy_bytes: 4096,
    });
    assert_eq!(subscriber.read_latest().unwrap().value, 2);
    drop(host);
    let (rebound_control, mut rebound) = bus.create_host(1).unwrap();
    let rebound_key = rebound_control.new_binding().unwrap();
    let rebound_publisher = rebound_control.prepare(&topic, rebound_key).unwrap();
    assert!(pointer == rebound_publisher.handle().pointer);
    let update = rebound_control
        .prepare_update(&[rebound_publisher.erase()])
        .unwrap();
    let rebound_op = update.op_bindings(rebound_key).unwrap();
    drop(rebound.activate(update).unwrap());
    let mut late = bus.subscribe(&topic, Default::default()).unwrap();
    assert_eq!(late.read_latest().unwrap().value, 2);
    assert!(
        matches!(rebound.scope(&rebound_op).publish(&rebound_publisher.handle(), 3).unwrap(), PublishOutcome::Published(meta) if meta.sequence == 3 && meta.activation_generation == 1)
    );
}

#[test]
fn cleanup_root_outlives_bus_rt_and_retired_owners_and_actual_cell_frees_on_cleanup_thread() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let baseline = bus.budget_used();
    let topic = bus.register_stream_value("value", 0_u32, 2).unwrap();
    let subscriber = bus.subscribe(&topic, Default::default()).unwrap();
    let (control, mut host) = bus.create_host(1).unwrap();
    let cleanup = control.clone();
    let ledger = cleanup.root.budget.clone();
    let key = control.new_binding().unwrap();
    let publisher = control.prepare(&topic, key).unwrap();
    let handle = publisher.handle();
    let address = handle.pointer.address();
    let update = control.prepare_update(&[publisher.erase()]).unwrap();
    let op = update.op_bindings(key).unwrap();
    drop(host.activate(update).unwrap());
    let mut update = control.prepare_update(&[publisher.erase()]).unwrap();
    let next_op = update.op_bindings(key).unwrap();
    drop(bus);
    drop(control);
    let (host, retired, op, next_op, counts, rt_thread) = std::thread::spawn(move || {
        let rt_thread = std::thread::current().id();
        let mut retired = None;
        let counts = allocator::measure(|| {
            host.begin_block();
            assert!(host.scope(&op).demand(&handle).unwrap().active);
            assert!(matches!(host.scope(&op).publish(&handle, 1), Ok(PublishOutcome::Published(meta)) if meta.sequence == 1));
            drop(host.activation(&mut update).unwrap());
            assert!(matches!(host.scope(&op).publish(&handle, 2), Ok(PublishOutcome::Published(meta)) if meta.sequence == 2));
            retired = Some(host.activation(&mut update).unwrap().commit());
            assert!(matches!(host.scope(&next_op).publish(&handle, 3), Ok(PublishOutcome::DroppedFull { sequence: 3 })));
        });
        (host, retired, op, next_op, counts, rt_thread)
    }).join().unwrap();
    assert_eq!(counts, allocator::Counts::default());
    let (frees, cleanup_thread) = std::thread::spawn(move || {
        let cleanup_thread = std::thread::current().id();
        let frees = allocator::frees(|| {
            drop((
                host, retired, op, next_op, publisher, subscriber, topic, cleanup,
            ))
        });
        (frees, cleanup_thread)
    })
    .join()
    .unwrap();
    assert_ne!(rt_thread, cleanup_thread);
    assert!(
        frees.events[..frees.count].contains(&Some((address, cleanup_thread))),
        "actual producer cell box must free on cleanup thread"
    );
    assert!(
        frees.count > 10,
        "producer/state/transport/lease/reservation owners really freed"
    );
    assert!(
        frees.events[..frees.count]
            .iter()
            .all(|event| event.unwrap().1 == cleanup_thread)
    );
    assert_eq!(
        ledger.used(),
        baseline,
        "all producer, state, lease, table, slot and host charges must refund after real cleanup"
    );
}

#[test]
fn all_host_identity_allocations_are_checked_without_wrapping() {
    let counter = AtomicU64::new(u64::MAX);
    assert_eq!(identity(&counter), Err(HostError::BindingExhausted));
    assert_eq!(counter.load(Ordering::Acquire), u64::MAX);
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("exhaustion", 0_u32).unwrap();
    let (control, _host) = bus.create_host(1).unwrap();
    let key = control.new_binding().unwrap();
    let publisher = control.prepare(&topic, key).unwrap();
    control.root.identities.store(u64::MAX, Ordering::Release);
    assert_eq!(control.new_binding(), Err(HostError::BindingExhausted));
    assert!(matches!(
        control.prepare(&topic, key),
        Err(HostError::BindingExhausted)
    ));
    assert!(matches!(
        control.prepare_update(&[publisher.erase()]),
        Err(HostError::BindingExhausted)
    ));
    assert_eq!(bus.unregister(&topic), Err(UnregisterError::Busy));
}

#[test]
fn new_topic_activation_and_owned_failure_move_complete_preallocated_owners_without_free() {
    let mut bus = Bus::new(Default::default()).unwrap();
    let topic = bus.register_latest_value("existing", 0_u32).unwrap();
    let _subscriber = bus.subscribe(&topic, Default::default()).unwrap();
    let (control, mut host) = bus.create_host(2).unwrap();
    let key = control.new_binding().unwrap();
    let publisher = control.prepare(&topic, key).unwrap();
    let update = control.prepare_update(&[publisher.erase()]).unwrap();
    drop(host.activate(update).unwrap());
    host.begin_block();
    let new_topic = bus.register_stream_value("new", 0_u32, 2).unwrap();
    let _new_subscriber = bus.subscribe(&new_topic, Default::default()).unwrap();
    let new_publisher = control.prepare(&new_topic, key).unwrap();
    let pointer = new_publisher.handle().pointer;
    let stale = control
        .prepare_update(&[publisher.erase(), new_publisher.erase()])
        .unwrap();
    let update = control
        .prepare_update(&[publisher.erase(), new_publisher.erase()])
        .unwrap();
    let op = update.op_bindings(key).unwrap();
    let mut retired = None;
    let mut failed = None;
    assert_eq!(
        allocator::measure(|| {
            retired = Some(host.activate(update).unwrap());
            host.begin_block();
            host.scope(&op).publish(&new_publisher.handle(), 5).unwrap();
            failed = Some(host.activate(stale).unwrap_err());
        }),
        allocator::Counts::default()
    );
    assert!(pointer == new_publisher.handle().pointer);
    let failure = failed.unwrap();
    assert_eq!(failure.error, ActivateError::StaleBasis);
    assert!(failure.update.op_bindings(key).is_ok());
    drop(retired);
}
