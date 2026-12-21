use super::super::rows::Admission;
use super::super::worker::{Endpoint, Mailbox, SnapshotInputs};
use super::super::{ApplicationSession, EndpointSessions, SessionRowKind, SessionWrite};
use std::{collections::BTreeMap, sync::Arc};

#[test]
fn replacement_drops_queued_writes_and_invalidates_a_dequeued_write() {
    let id = "endpoint".to_owned();
    let instance = vec!["session".to_owned()];
    let mut mailbox = Mailbox::default();
    mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
    mailbox.snapshot = Arc::new(BTreeMap::from([(
        id.clone(),
        EndpointSessions {
            native_identity: [1, 2, 3],
            generation: 5,
            rows: vec![ApplicationSession {
                key: "instance:session".to_owned(),
                kind: SessionRowKind::Unknown,
                name: None,
                icon: None,
                instances: instance.clone(),
                active: true,
                can_move: false,
                meter: None,
                volume: Some(0.6),
                mixed: false,
                muted: false,
            }],
            error: None,
            write_error: None,
        },
    )]));
    assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.2)));
    let dequeued = mailbox.writes.pop_front().unwrap();
    assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.3)));
    mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
    assert!(mailbox.is_current(&dequeued));
    assert_eq!(mailbox.writes.len(), 1);
    assert!(!mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(1.5)));
    assert_eq!(mailbox.writes.len(), 1);
    let held = mailbox.snapshot.clone();

    mailbox.replace_targets(vec![(id.clone(), [1, 2, 4])]);
    assert!(mailbox.writes.is_empty());
    assert!(mailbox.snapshot.is_empty());
    assert_eq!(held[&id].native_identity, [1, 2, 3]);
    assert!(!mailbox.is_current(&dequeued));
    assert!(!mailbox.enqueue(id.clone(), 5, instance, SessionWrite::Volume(0.7)));
    mailbox.replace_targets(vec![(id, [1, 2, 3])]);
    assert!(!mailbox.is_current(&dequeued));
}

#[test]
fn a_mute_write_replaces_the_rows_pending_write() {
    let id = "endpoint".to_owned();
    let instance = vec!["session".to_owned()];
    let mut mailbox = Mailbox::default();
    mailbox.replace_targets(vec![(id.clone(), [1, 2, 3])]);
    mailbox.snapshot = Arc::new(BTreeMap::from([(
        id.clone(),
        EndpointSessions {
            native_identity: [1, 2, 3],
            generation: 5,
            rows: vec![ApplicationSession {
                key: "instance:session".to_owned(),
                kind: SessionRowKind::Unknown,
                name: None,
                icon: None,
                instances: instance.clone(),
                active: true,
                can_move: false,
                meter: None,
                volume: Some(0.6),
                mixed: false,
                muted: false,
            }],
            error: None,
            write_error: None,
        },
    )]));
    assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Volume(0.4)));
    assert!(mailbox.enqueue(id.clone(), 5, instance.clone(), SessionWrite::Mute(true)));
    assert_eq!(mailbox.writes.len(), 1);
    assert!(matches!(mailbox.writes[0].value, SessionWrite::Mute(true)));
    let write = &mailbox.writes[0];
    assert_eq!(write.endpoint, id);
    assert_eq!(write.generation, 5);
    assert_eq!(write.instances, instance);
}

#[test]
fn unchanged_endpoint_content_keeps_the_published_snapshot_arc() {
    let id = "endpoint".to_owned();
    let admission = Admission {
        token: [1, 2, 3],
        serial: 7,
    };
    let state = EndpointSessions {
        native_identity: [1, 2, 3],
        generation: 5,
        rows: vec![ApplicationSession {
            key: "instance:session".to_owned(),
            kind: SessionRowKind::Unknown,
            name: None,
            icon: None,
            instances: vec!["session".to_owned()],
            active: true,
            can_move: false,
            meter: None,
            volume: Some(0.6),
            mixed: false,
            muted: false,
        }],
        error: None,
        write_error: None,
    };
    let endpoints = BTreeMap::from([(
        id.clone(),
        Endpoint {
            admission,
            state: state.clone(),
            subscription: None,
        },
    )]);
    let admitted = BTreeMap::from([(id.clone(), admission)]);
    let mut published: Arc<BTreeMap<String, EndpointSessions>> = Arc::new(BTreeMap::new());
    let inputs = SnapshotInputs::new(&endpoints, &admitted);
    assert!(inputs.apply_to(&mut published, &admitted));
    let first = Arc::clone(&published);
    assert_eq!(published.get(&id), Some(&state));

    // Identical content on the next pass must not clone rows or swap the Arc.
    assert!(!inputs.apply_to(&mut published, &admitted));
    assert!(Arc::ptr_eq(&first, &published));

    // A real metadata change rebuilds and publishes a fresh snapshot.
    let mut changed = endpoints;
    changed.get_mut(&id).unwrap().state.generation = 6;
    let inputs = SnapshotInputs::new(&changed, &admitted);
    assert!(inputs.apply_to(&mut published, &admitted));
    assert!(!Arc::ptr_eq(&first, &published));
    assert_eq!(published[&id].generation, 6);

    // A mailbox admission change under the same endpoints removes the row.
    let mut replaced = admitted.clone();
    replaced.insert(
        id.clone(),
        Admission {
            token: [1, 2, 4],
            serial: 8,
        },
    );
    let inputs = SnapshotInputs::new(&changed, &admitted);
    assert!(inputs.apply_to(&mut published, &replaced));
    assert!(published.is_empty());
    assert!(!inputs.apply_to(&mut published, &replaced));
}
