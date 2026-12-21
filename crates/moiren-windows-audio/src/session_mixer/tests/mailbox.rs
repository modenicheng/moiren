use super::super::worker::Mailbox;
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
