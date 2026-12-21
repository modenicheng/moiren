use super::super::rows::{ObservedSession, Targets, group_sessions, valid_scalar};
use super::super::{EndpointSessions, SessionRowKind};
use std::{collections::BTreeMap, path::Path};

fn observed<'a>(
    kind: SessionRowKind,
    application: Option<&'a str>,
    active: bool,
    volume: Option<f32>,
) -> ObservedSession<'a> {
    ObservedSession {
        kind,
        application: application.map(Path::new),
        name: Some("Player"),
        active,
        movable: kind == SessionRowKind::Application,
        volume,
        mute: Some(true),
    }
}

#[test]
fn groups_by_full_identity_not_display_name_and_keeps_fallbacks_separate() {
    use SessionRowKind::*;
    let a = Some(r"C:\A\player.exe");
    let b = Some(r"C:\B\player.exe");
    let rows = group_sessions(BTreeMap::from([
        ("a1", observed(Application, a, false, Some(0.4))),
        ("a2", observed(Application, a, true, Some(0.4))),
        ("b", observed(Application, b, true, Some(0.7))),
        ("s1", observed(Shared, None, true, Some(0.3))),
        ("s2", observed(Shared, None, true, Some(0.3))),
        ("sys", observed(System, None, true, Some(0.5))),
        ("u1", observed(Unknown, None, false, None)),
        ("u2", observed(Unknown, None, false, None)),
    ]));
    assert_eq!(rows.len(), 7);
    let grouped = rows.iter().find(|row| row.instances.len() == 2).unwrap();
    assert_eq!(grouped.instances, ["a1", "a2"]);
    assert_eq!(grouped.volume, Some(0.4));
    assert!(grouped.active && grouped.muted);
    assert!(!grouped.mixed);
}

#[test]
fn distinguishes_conflicting_readback_from_unavailable_readback() {
    let rows = group_sessions(BTreeMap::from([
        (
            "a1",
            observed(SessionRowKind::Application, Some("a"), true, Some(0.22)),
        ),
        (
            "a2",
            observed(SessionRowKind::Application, Some("a"), true, Some(0.81)),
        ),
        (
            "b1",
            observed(SessionRowKind::Application, Some("b"), true, Some(0.74)),
        ),
        (
            "b2",
            ObservedSession {
                mute: None,
                ..observed(SessionRowKind::Application, Some("b"), true, None)
            },
        ),
    ]));
    assert!(rows[0].mixed);
    assert_eq!(rows[0].volume, None);
    assert!(!rows[1].mixed);
    assert_eq!(rows[1].volume, None);
    assert!(!rows[1].muted);
}

#[test]
fn a_write_requires_a_current_generation_and_one_complete_row() {
    let rows = group_sessions(BTreeMap::from([
        (
            "a1",
            observed(SessionRowKind::Application, Some("a"), true, Some(0.4)),
        ),
        (
            "a2",
            observed(SessionRowKind::Application, Some("a"), true, Some(0.4)),
        ),
        (
            "b1",
            observed(SessionRowKind::Unknown, None, true, Some(0.4)),
        ),
    ]));
    let endpoint = EndpointSessions {
        native_identity: [1, 2, 3],
        generation: 8,
        rows,
        error: None,
        write_error: None,
    };
    let allows = |generation, ids: &[&str]| {
        endpoint.permits(
            generation,
            &ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
        )
    };
    assert!(allows(8, &["a1", "a2"]));
    assert!(allows(8, &["b1"]));
    assert!(!allows(7, &["a1", "a2"]));
    assert!(!allows(8, &["a1"]));
    assert!(!allows(8, &["a1", "a2", "b1"]));
    assert!(!allows(8, &["a1", "a1"]));
    assert!(!allows(8, &[]));
    assert!(!valid_scalar(f32::NAN));
    assert!(!valid_scalar(1.01));
    assert!(endpoint.same_membership(&endpoint.rows));
    assert!(!endpoint.same_membership(&endpoint.rows[..1]));
}

#[test]
fn observing_a_replacement_or_removal_retires_the_previous_admission() {
    let mut targets = Targets::default();
    let id = "endpoint".to_owned();
    targets.replace(vec![(id.clone(), [1, 2, 3])]);
    let first = targets.admitted[&id];
    targets.replace(vec![(id.clone(), [1, 2, 3])]);
    assert_eq!(targets.admitted[&id], first);
    targets.replace(vec![(id.clone(), [1, 2, 4])]);
    assert_ne!(targets.admitted[&id], first);
    targets.replace(vec![(id.clone(), [1, 2, 3])]);
    assert_ne!(targets.admitted[&id], first);
    let before_removal = targets.admitted[&id];
    targets.replace(Vec::new());
    targets.replace(vec![(id.clone(), [1, 2, 3])]);
    assert_ne!(targets.admitted[&id], before_removal);
}
