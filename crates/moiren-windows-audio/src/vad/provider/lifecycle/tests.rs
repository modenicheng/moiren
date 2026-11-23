use super::*;
use crate::vad::{Capabilities, EndpointSnapshot};

#[path = "fault_tests.rs"]
mod fault_tests;
#[path = "gate_close_tests.rs"]
mod gate_close_tests;

fn id() -> VirtualEndpointId {
    VirtualEndpointId::from_bytes([0x31; 16])
}
fn spec() -> ExportSpec {
    ExportSpec {
        id: id(),
        intent: Intent::Playback,
        channels: Channels::Stereo,
        name: "Named application playback".into(),
        allow_default: false,
    }
}
fn snapshot(state: PdoState, stream: u64, gate: u64, open: bool) -> EndpointSnapshot {
    snapshot_generation(state, stream, gate, open, 11)
}
fn snapshot_generation(
    state: PdoState,
    stream: u64,
    gate: u64,
    open: bool,
    generation: u64,
) -> EndpointSnapshot {
    snapshot_native(
        state,
        stream,
        gate,
        open,
        generation,
        (StreamState::Running, true, state == PdoState::Present),
    )
}
fn snapshot_native(
    state: PdoState,
    stream: u64,
    gate: u64,
    open: bool,
    generation: u64,
    (stream_state, policy_prepared, audio_ready): (StreamState, bool, bool),
) -> EndpointSnapshot {
    snapshot_native_with_status(
        state,
        stream,
        gate,
        open,
        generation,
        (stream_state, policy_prepared, audio_ready),
        0,
    )
}
fn snapshot_native_with_status(
    state: PdoState,
    stream: u64,
    gate: u64,
    open: bool,
    generation: u64,
    (stream_state, policy_prepared, audio_ready): (StreamState, bool, bool),
    last_status: u32,
) -> EndpointSnapshot {
    fn put32(b: &mut [u8], o: usize, v: u32) {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], o: usize, v: u64) {
        b[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    let mut caps = [0; 64];
    for (o, v) in [
        (0, 64),
        (4, 2),
        (8, 31),
        (12, 64),
        (16, 1),
        (20, 48000),
        (24, 3),
        (28, 6),
        (32, 6),
        (36, 4),
        (48, 4800),
    ] {
        put32(&mut caps, o, v);
    }
    put64(&mut caps, 40, 7);
    let caps = Capabilities::decode(&caps).unwrap();
    let mut bytes = [0; 128];
    for (o, v) in [
        (0, 128),
        (4, 2),
        (16, state as u32),
        (20, 1),
        (24, 2),
        (28, u32::from(open)),
        (32, u32::from(policy_prepared)),
        (36, u32::from(audio_ready)),
        (
            88,
            if stream_state == StreamState::Closed {
                0
            } else {
                2
            },
        ),
        (
            92,
            if stream_state == StreamState::Closed {
                0
            } else {
                480
            },
        ),
        (96, last_status),
        (100, stream_state as u32),
    ] {
        put32(&mut bytes, o, v);
    }
    for (o, v) in [
        (8, generation),
        (40, 7),
        (48, generation),
        (56, stream),
        (64, gate),
    ] {
        put64(&mut bytes, o, v);
    }
    bytes[72..88].copy_from_slice(&StableEndpointId::from_virtual_endpoint_id(id()).to_le_bytes());
    EndpointSnapshot::decode(&bytes, caps).unwrap()
}

struct Fake {
    current: EndpointSnapshot,
    creates: Vec<ExportSpec>,
    identity_modes: Vec<super::super::super::PublicationMode>,
    identity_capable: bool,
    gates: Vec<bool>,
    remove_calls: usize,
    fail_create: bool,
    defer_create: bool,
    fail_remove: bool,
    already_removed_at_remove: bool,
    revoke_on_remove_failure: bool,
    fail_query: bool,
    query_calls: usize,
    creating: bool,
    revoke_on_open: Option<Arc<Admission>>,
    observe_close: Option<Arc<SessionState>>,
    fail_close: bool,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            current: snapshot(PdoState::Present, 3, 5, false),
            creates: Vec::new(),
            identity_modes: Vec::new(),
            identity_capable: true,
            gates: Vec::new(),
            remove_calls: 0,
            fail_create: false,
            defer_create: false,
            fail_remove: false,
            already_removed_at_remove: false,
            revoke_on_remove_failure: false,
            fail_query: false,
            query_calls: 0,
            creating: false,
            revoke_on_open: None,
            observe_close: None,
            fail_close: false,
        }
    }
}
impl EndpointControl for Fake {
    fn preflight_identity(&mut self) -> Result<(), BackendError> {
        if self.identity_capable {
            Ok(())
        } else {
            Err(BackendError::Unsupported(
                "identity capability unavailable".into(),
            ))
        }
    }
    fn create_identity(
        &mut self,
        spec: &ExportSpec,
        mode: super::super::super::PublicationMode,
    ) -> Result<Option<EndpointSnapshot>, BackendError> {
        assert!(
            self.identity_capable,
            "missing capability must fail before CREATE dispatch"
        );
        self.identity_modes.push(mode);
        self.create(spec)
    }
    fn create(&mut self, spec: &ExportSpec) -> Result<Option<EndpointSnapshot>, BackendError> {
        self.creates.push(spec.clone());
        if self.defer_create {
            return Ok(None);
        }
        if self.fail_create {
            return Err(unavailable("CREATE timeout"));
        }
        self.current = snapshot_generation(
            if self.creating {
                PdoState::Creating
            } else {
                PdoState::Present
            },
            3,
            5,
            false,
            10 + self.creates.len() as u64,
        );
        Ok(Some(self.current))
    }
    fn query(&mut self, _: EndpointSnapshot) -> Result<EndpointSnapshot, BackendError> {
        self.query_calls += 1;
        if self.fail_query {
            return Err(unavailable("QUERY timeout"));
        }
        Ok(self.current)
    }
    fn gate(
        &mut self,
        previous: EndpointSnapshot,
        open: bool,
    ) -> Result<EndpointSnapshot, BackendError> {
        assert_eq!(stamp(previous), stamp(self.current));
        self.gates.push(open);
        if !open {
            if let Some(session) = &self.observe_close {
                assert!(
                    !session.admitted(),
                    "local admission must be revoked before submitting native gate close"
                );
            }
            if self.fail_close {
                return Err(unavailable("SET_GATE close failure"));
            }
        }
        if open && (!previous.policy_prepared() || !previous.audio_ready()) {
            return Err(unavailable("SET_GATE requires prepared policy and audio"));
        }
        self.current = snapshot_native(
            PdoState::Present,
            previous.stream_generation(),
            previous.gate_epoch() + u64::from(previous.gate_open() && !open),
            open,
            previous.endpoint_generation(),
            (
                previous.stream_state(),
                previous.policy_prepared(),
                previous.audio_ready(),
            ),
        );
        if open && let Some(authority) = &self.revoke_on_open {
            authority.set(None);
        }
        Ok(self.current)
    }
    fn remove(&mut self, previous: EndpointSnapshot) -> Result<EndpointSnapshot, BackendError> {
        self.remove_calls += 1;
        if self.fail_remove {
            if self.revoke_on_remove_failure {
                // The real driver revokes before asking ACX to remove the
                // child. ACX can reject that call after State became Removing.
                self.current = snapshot_generation(
                    PdoState::Removing,
                    previous.stream_generation(),
                    previous.gate_epoch(),
                    false,
                    previous.endpoint_generation(),
                );
            }
            return Err(unavailable("REMOVE timeout"));
        }
        self.current = snapshot_generation(
            if self.already_removed_at_remove {
                PdoState::Removed
            } else {
                PdoState::Removing
            },
            previous.stream_generation(),
            previous.gate_epoch(),
            false,
            previous.endpoint_generation(),
        );
        Ok(self.current)
    }
}

#[test]
fn explicit_identity_mode_is_preserved_through_real_lifecycle_dispatch() {
    use crate::vad::PublicationMode;
    for mode in [
        PublicationMode::EstablishNew,
        PublicationMode::ReopenOrAdopt,
    ] {
        let mut lifecycle = Lifecycle::new(Fake {
            creating: true,
            ..Fake::default()
        });
        lifecycle.create_identity(spec(), mode).unwrap();
        assert_eq!(lifecycle.control.identity_modes, [mode]);
        assert_eq!(lifecycle.control.creates, [spec()]);
        lifecycle.create_identity(spec(), mode).unwrap();
        assert_eq!(lifecycle.control.identity_modes, [mode]);
        let other = match mode {
            PublicationMode::EstablishNew => PublicationMode::ReopenOrAdopt,
            PublicationMode::ReopenOrAdopt => PublicationMode::EstablishNew,
        };
        assert!(lifecycle.create_identity(spec(), other).is_err());
        assert!(lifecycle.create(spec()).is_err());
    }
    let mut legacy = Lifecycle::new(Fake::default());
    legacy.create(spec()).unwrap();
    assert!(legacy.control.identity_modes.is_empty());
    assert!(
        legacy
            .create_identity(spec(), PublicationMode::ReopenOrAdopt)
            .is_err()
    );
}

#[test]
fn identity_preflight_failure_never_strands_unknown_ownership() {
    use crate::vad::PublicationMode;
    let mut lifecycle = Lifecycle::new(Fake {
        identity_capable: false,
        ..Fake::default()
    });
    assert!(
        lifecycle
            .create_identity(spec(), PublicationMode::ReopenOrAdopt)
            .is_err()
    );
    assert!(lifecycle.endpoints.is_empty());
    assert!(lifecycle.control.creates.is_empty());
    assert!(lifecycle.control.identity_modes.is_empty());
    lifecycle.create(spec()).unwrap(); // Failure is not uncertain CREATE ownership.

    let mut lifecycle = Lifecycle::new(Fake::default());
    let mut invalid = spec();
    invalid.id = VirtualEndpointId::from_bytes([0; 16]);
    assert!(
        lifecycle
            .create_identity(invalid, PublicationMode::EstablishNew)
            .is_err()
    );
    assert!(lifecycle.endpoints.is_empty());
    assert!(lifecycle.control.identity_modes.is_empty());
}

#[test]
fn prepared_establishment_can_transition_to_reopen_for_reconciliation_and_rename() {
    use crate::vad::PublicationMode;
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle
        .create_identity(spec(), PublicationMode::EstablishNew)
        .unwrap();
    lifecycle
        .create_identity(spec(), PublicationMode::ReopenOrAdopt)
        .unwrap();
    assert_eq!(
        lifecycle.control.identity_modes,
        [PublicationMode::EstablishNew]
    );
    assert_eq!(
        lifecycle.endpoints[&id()].publication_mode,
        Some(PublicationMode::ReopenOrAdopt)
    );
    assert!(
        lifecycle
            .create_identity(spec(), PublicationMode::EstablishNew)
            .is_err()
    );

    // The app retires a token only after a prepared Present. A failed or still
    // Creating resource never authorizes changing an uncertain create decision.
    for unprepared in [
        snapshot_native(
            PdoState::Creating,
            0,
            0,
            false,
            11,
            (StreamState::Closed, false, false),
        ),
        snapshot_native(
            PdoState::Present,
            3,
            5,
            false,
            11,
            (StreamState::Running, false, false),
        ),
    ] {
        lifecycle.endpoints.get_mut(&id()).unwrap().publication_mode =
            Some(PublicationMode::EstablishNew);
        lifecycle.endpoints.get_mut(&id()).unwrap().snapshot = Some(unprepared);
        assert!(
            lifecycle
                .create_identity(spec(), PublicationMode::ReopenOrAdopt)
                .is_err()
        );
    }
    lifecycle.endpoints.get_mut(&id()).unwrap().snapshot =
        Some(snapshot(PdoState::Removed, 3, 5, false));
    let mut renamed = spec();
    renamed.name = "Renamed with original stable ID".into();
    lifecycle
        .create_identity(renamed.clone(), PublicationMode::ReopenOrAdopt)
        .unwrap();
    assert_eq!(
        lifecycle.control.identity_modes,
        [
            PublicationMode::EstablishNew,
            PublicationMode::ReopenOrAdopt
        ]
    );
    assert_eq!(lifecycle.control.creates.last(), Some(&renamed));
}
fn prepared(lifecycle: &mut Lifecycle<Fake>, admission: Arc<Admission>) -> Arc<SessionState> {
    let session = Arc::new(SessionState::new(admission));
    session.active.store(true, Ordering::Release);
    lifecycle
        .endpoints
        .get_mut(&id())
        .unwrap()
        .sessions
        .push(session.clone());
    session
}

#[test]
fn named_creation_and_engine_activation_do_not_admit_native_audio() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let admission = Arc::new(Admission::new());
    let session = prepared(&mut lifecycle, admission.clone());
    assert!(session.prepared());
    assert!(!session.admitted());
    assert!(!lifecycle.poll()[0].snapshot.unwrap().gate_open());
    assert_eq!(
        lifecycle.control.creates[0].name,
        "Named application playback"
    );
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 9, 1, &admission)
            .is_err()
    );
    assert!(lifecycle.control.gates.is_empty());
}

#[test]
fn prepared_idle_endpoint_can_be_admitted_without_a_native_client() {
    for stream_state in [StreamState::Closed, StreamState::Paused] {
        let mut lifecycle = Lifecycle::new(Fake::default());
        lifecycle.create(spec()).unwrap();
        lifecycle.control.current = snapshot_native(
            PdoState::Present,
            u64::from(stream_state != StreamState::Closed),
            5,
            false,
            11,
            (stream_state, true, true),
        );
        let view = lifecycle.poll().remove(0);
        let expected = stamp(view.snapshot.unwrap());
        let admission = Arc::new(Admission::new());
        let ticket = admission.set(Some(9));
        assert!(
            lifecycle
                .gate(id(), expected, true, 9, ticket, &admission)
                .is_err()
        );
        assert!(
            lifecycle.control.gates.is_empty(),
            "an owner must be prepared first"
        );

        let session = prepared(&mut lifecycle, admission.clone());
        lifecycle
            .gate(id(), expected, true, 9, ticket, &admission)
            .unwrap();
        assert!(session.admitted());
        assert_eq!(lifecycle.control.gates, vec![true]);
        assert_eq!(lifecycle.control.current.stream_state(), stream_state);
        assert!(lifecycle.control.current.gate_open());
        let (current, changed) = super::super::transport::poll(
            &mut lifecycle.control,
            lifecycle.endpoints[&id()].snapshot.unwrap(),
            &session,
        )
        .unwrap();
        assert!(!changed);
        assert!(
            current.gate_open(),
            "idle polling must preserve valid admission"
        );
    }
}

#[test]
fn endpoint_policy_and_audio_readiness_are_required_even_with_a_prepared_owner() {
    for (policy, audio) in [(false, false), (true, false)] {
        let mut lifecycle = Lifecycle::new(Fake::default());
        lifecycle.create(spec()).unwrap();
        lifecycle.control.current = snapshot_native(
            PdoState::Present,
            3,
            5,
            false,
            11,
            (StreamState::Running, policy, audio),
        );
        let expected = stamp(lifecycle.poll()[0].snapshot.unwrap());
        let admission = Arc::new(Admission::new());
        prepared(&mut lifecycle, admission.clone());
        let ticket = admission.set(Some(9));
        assert!(
            lifecycle
                .gate(id(), expected, true, 9, ticket, &admission)
                .is_err()
        );
        assert!(lifecycle.control.gates.is_empty());
    }
}

#[test]
fn native_client_reopening_fences_idle_admission_until_a_fresh_dispatch() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    lifecycle.control.current = snapshot_native(
        PdoState::Present,
        0,
        5,
        false,
        11,
        (StreamState::Closed, true, true),
    );
    let old_stamp = stamp(lifecycle.poll()[0].snapshot.unwrap());
    let admission = Arc::new(Admission::new());
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    lifecycle
        .gate(id(), old_stamp, true, 9, ticket, &admission)
        .unwrap();
    let previous = lifecycle.control.current;
    lifecycle.control.current = snapshot(PdoState::Present, 1, 6, false);
    let (_, changed) =
        super::super::transport::poll(&mut lifecycle.control, previous, &session).unwrap();
    assert!(changed);
    assert!(!session.admitted());
    assert!(!lifecycle.control.current.gate_open());
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 1);
    assert!(
        lifecycle
            .gate(id(), old_stamp, true, 9, ticket, &admission)
            .is_err()
    );
    assert_eq!(
        lifecycle.control.gates,
        vec![true],
        "never replay an old open"
    );
    let fresh_stamp = stamp(lifecycle.poll()[0].snapshot.unwrap());
    assert!(
        lifecycle
            .gate(id(), fresh_stamp, true, 8, ticket, &admission)
            .is_err()
    );
    lifecycle
        .gate(id(), fresh_stamp, true, 9, ticket, &admission)
        .unwrap();
    assert!(session.admitted());
    assert!(lifecycle.control.current.gate_open());
}

#[test]
fn every_snapshot_epoch_and_active_revision_are_checked_before_open() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let admission = Arc::new(Admission::new());
    prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    for index in 0..5 {
        let mut expected = [11, 7, 11, 3, 5];
        expected[index] += 1;
        assert!(
            lifecycle
                .gate(id(), expected, true, 9, ticket, &admission)
                .is_err()
        );
    }
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 8, ticket, &admission)
            .is_err()
    );
    lifecycle.control.current = snapshot(PdoState::Present, 4, 6, false);
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
            .is_err()
    );
    assert!(
        lifecycle.control.gates.is_empty(),
        "stale actions must never reach SET_GATE"
    );
}

#[test]
fn stop_racing_overlapped_open_closes_result_and_keeps_endpoint() {
    let admission = Arc::new(Admission::new());
    let mut lifecycle = Lifecycle::new(Fake {
        revoke_on_open: Some(admission.clone()),
        ..Fake::default()
    });
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
            .is_err()
    );
    assert_eq!(lifecycle.control.gates, vec![true, false]);
    assert!(!session.admitted());
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Present
    );
    assert_eq!(lifecycle.control.remove_calls, 0);
}

#[test]
fn removal_requires_pcm_drain_and_keeps_tracking_on_timeout() {
    let mut lifecycle = Lifecycle::new(Fake {
        fail_remove: true,
        ..Fake::default()
    });
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, Arc::new(Admission::new()));
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 5]).is_err());
    assert_eq!(lifecycle.control.remove_calls, 0);
    session.drained.store(true, Ordering::Release);
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 5]).is_err());
    let views = lifecycle.poll();
    assert!(views[0].removing);
    assert_eq!(views[0].snapshot.unwrap().state(), PdoState::Present);
    let mut changed = spec();
    changed.allow_default = true;
    assert!(lifecycle.create(changed).is_err());
    assert_eq!(lifecycle.control.creates.len(), 1);
}

#[test]
fn failed_remove_retries_revoked_state_until_submission_is_acknowledged() {
    let mut lifecycle = Lifecycle::new(Fake {
        fail_remove: true,
        revoke_on_remove_failure: true,
        ..Fake::default()
    });
    lifecycle.create(spec()).unwrap();
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 5]).is_err());
    assert_eq!(lifecycle.control.current.state(), PdoState::Removing);
    let views = lifecycle.poll();
    assert_eq!(
        lifecycle.control.remove_calls, 2,
        "Removing reports revocation, not successful ACX submission"
    );
    assert!(
        views[0].error.is_some(),
        "QUERY must not hide a failed REMOVE"
    );
    assert!(views[0].removing);
    assert!(lifecycle.create(spec()).is_err());

    lifecycle.control.fail_remove = false;
    let views = lifecycle.poll();
    assert_eq!(lifecycle.control.remove_calls, 3);
    assert!(views[0].error.is_none());
    assert_eq!(views[0].snapshot.unwrap().state(), PdoState::Removing);
    for _ in 0..4 {
        lifecycle.poll();
    }
    assert_eq!(
        lifecycle.control.remove_calls, 3,
        "accepted asynchronous removal must only be observed, not resubmitted"
    );
    assert!(lifecycle.create(spec()).is_err());
    lifecycle.control.current = snapshot_generation(PdoState::Removed, 3, 5, false, 11);
    lifecycle.poll();
    lifecycle.create(spec()).unwrap();
}

#[test]
fn explicit_retry_of_failed_remove_is_not_suppressed_by_revoked_snapshot() {
    let mut lifecycle = Lifecycle::new(Fake {
        fail_remove: true,
        revoke_on_remove_failure: true,
        ..Fake::default()
    });
    lifecycle.create(spec()).unwrap();
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 5]).is_err());
    lifecycle.control.fail_remove = false;
    lifecycle.retire(id(), [11, 7, 11, 3, 5]).unwrap();
    assert_eq!(lifecycle.control.remove_calls, 2);
    lifecycle.retire(id(), [11, 7, 11, 3, 5]).unwrap();
    assert_eq!(lifecycle.control.remove_calls, 2);
}

#[test]
fn remove_reply_needs_one_direct_query_before_becoming_retirement_evidence() {
    for query_fails in [false, true] {
        let mut lifecycle = Lifecycle::new(Fake {
            already_removed_at_remove: true,
            ..Fake::default()
        });
        lifecycle.create(spec()).unwrap();
        lifecycle.retire(id(), [11, 7, 11, 3, 5]).unwrap();
        let terminal = lifecycle.control.current;
        assert_eq!(terminal.state(), PdoState::Removed);
        let queries = lifecycle.control.query_calls;
        lifecycle.control.fail_query = query_fails;

        let view = lifecycle.poll().remove(0);
        assert_eq!(lifecycle.control.query_calls, queries + 1);
        assert_eq!(view.snapshot, Some(terminal));
        assert_eq!(view.removed_via_query, !query_fails);
        assert_eq!(view.error.is_some(), query_fails);
        let retained = lifecycle.poll().remove(0);
        assert_eq!(lifecycle.control.query_calls, queries + 1);
        assert_eq!(retained.removed_via_query, !query_fails);
        assert_eq!(retained.diagnostic_provenance, view.diagnostic_provenance);

        lifecycle.control.fail_query = false;
        lifecycle.create(spec()).unwrap();
        let replaced = lifecycle.poll().remove(0);
        assert_eq!(replaced.snapshot.unwrap().state(), PdoState::Present);
        assert!(!replaced.removed_via_query);
    }
}

#[test]
fn poll_confirms_a_terminal_remove_retry_before_the_batch_is_returned() {
    let mut lifecycle = Lifecycle::new(Fake {
        fail_remove: true,
        revoke_on_remove_failure: true,
        already_removed_at_remove: true,
        ..Fake::default()
    });
    lifecycle.create(spec()).unwrap();
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 5]).is_err());
    lifecycle.control.fail_remove = false;
    let queries = lifecycle.control.query_calls;
    let view = lifecycle.poll().remove(0);
    assert_eq!(lifecycle.control.query_calls, queries + 2);
    assert_eq!(lifecycle.control.remove_calls, 2);
    assert_eq!(view.snapshot.unwrap().state(), PdoState::Removed);
    assert!(view.removed_via_query);
}

#[test]
fn windows_name_read_requires_the_following_regular_poll_to_confirm_its_lifetime() {
    use std::cell::RefCell;

    for (state, token, fail_query, expect_name) in [
        (PdoState::Present, 11, false, true),
        (PdoState::Removing, 11, false, false),
        (PdoState::Removed, 11, false, false),
        (PdoState::Present, 12, false, false),
        (PdoState::Present, 11, true, false),
    ] {
        let lifecycle = RefCell::new(Lifecycle::new(Fake::default()));
        lifecycle.borrow_mut().create(spec()).unwrap();
        lifecycle.borrow_mut().poll();
        let before = lifecycle.borrow().control.query_calls;
        let targets = lifecycle.borrow().name_targets();
        assert_eq!(lifecycle.borrow().control.query_calls, before);
        let prior = targets[0].snapshot.unwrap();
        let (views, names) = super::super::poll_after_name_read(
            || {
                // Move the native endpoint while the Windows property read
                // is in flight, with the stable ID and MMDevice ID unchanged.
                let mut lifecycle = lifecycle.borrow_mut();
                lifecycle.control.current = snapshot_generation(state, 4, 6, false, token);
                lifecycle.control.fail_query = fail_query;
                vec![VadEndpointNameObservation {
                    endpoint_id: id(),
                    native_identity: [
                        prior.pdo_token().get(),
                        prior.session_epoch(),
                        prior.endpoint_generation(),
                    ],
                    observed_qpc_100ns: None,
                    mmdevice_id: Some("same opaque MMDevice ID".into()),
                    name: Some("Windows name".into()),
                    device_state: Some(1),
                    device_state_error: None,
                    error: None,
                }]
            },
            || {
                lifecycle
                    .borrow_mut()
                    .poll()
                    .into_iter()
                    .map(Into::into)
                    .collect()
            },
        );
        assert_eq!(lifecycle.borrow().control.query_calls, before + 1);
        assert_eq!(names.len(), usize::from(expect_name), "{state:?}/{token}");
        if !fail_query {
            assert_eq!(views[0].snapshot.unwrap().state(), state);
        }
    }
}

#[test]
fn retirement_confirmation_queries_retained_removed_and_fails_closed() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let terminal = snapshot(PdoState::Removed, 3, 5, false);
    lifecycle.control.current = terminal;
    let view = lifecycle.poll().remove(0);
    assert_eq!(view.snapshot, Some(terminal));
    assert!(view.removed_via_query);
    let queries = lifecycle.control.query_calls;
    let expected = stamp(terminal);
    let mut stale = expected;
    stale[4] -= 1;
    assert!(lifecycle.confirm_retired(id(), stale).is_err());
    assert_eq!(lifecycle.control.query_calls, queries);

    assert_eq!(lifecycle.confirm_retired(id(), expected).unwrap(), terminal);
    assert_eq!(lifecycle.control.query_calls, queries + 1);

    lifecycle.control.fail_query = true;
    assert!(lifecycle.confirm_retired(id(), expected).is_err());
    lifecycle.control.fail_query = false;
    for mismatched in [
        snapshot(PdoState::Removing, 3, 5, false),
        snapshot(PdoState::Removed, 3, 6, false),
        snapshot_generation(PdoState::Removed, 3, 5, false, 12),
        snapshot_native_with_status(
            PdoState::Removed,
            3,
            5,
            false,
            11,
            (StreamState::Closed, false, false),
            0xc0000001,
        ),
    ] {
        lifecycle.control.current = mismatched;
        assert!(lifecycle.confirm_retired(id(), expected).is_err());
    }
    assert_eq!(lifecycle.control.query_calls, queries + 6);
    assert_eq!(lifecycle.endpoints[&id()].snapshot, Some(terminal));
}

#[test]
fn eligibility_and_name_recreate_only_after_observed_absence() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let mut changed = spec();
    changed.name = "Replacement name".into();
    changed.allow_default = true;
    assert!(lifecycle.create(changed.clone()).is_err());
    lifecycle.retire(id(), [11, 7, 11, 3, 5]).unwrap();
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Removing
    );
    assert!(lifecycle.create(changed.clone()).is_err());
    lifecycle.control.current = snapshot(PdoState::Removed, 3, 5, false);
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Removed
    );
    lifecycle.create(changed).unwrap();
    assert_eq!(lifecycle.control.creates.len(), 2);
    assert!(lifecycle.control.creates[1].allow_default);
    assert_eq!(lifecycle.control.creates[1].name, "Replacement name");
}

#[test]
fn deferred_create_can_retry_after_the_prior_session_child_is_destroyed() {
    let mut lifecycle = Lifecycle::new(Fake {
        defer_create: true,
        ..Fake::default()
    });
    assert!(lifecycle.create(spec()).is_err());
    assert!(lifecycle.create(spec()).is_err());
    assert_eq!(
        lifecycle.control.creates.len(),
        2,
        "a confirmed no-resource reply must not become an uncertain CREATE"
    );
    assert!(lifecycle.poll().is_empty(), "no new endpoint was created");
    lifecycle.control.defer_create = false;
    lifecycle.create(spec()).unwrap();
    assert_eq!(lifecycle.control.creates.len(), 3);
    let view = lifecycle.poll().remove(0);
    assert_eq!(view.snapshot.unwrap().state(), PdoState::Present);
    assert!(!view.snapshot.unwrap().gate_open());
    assert!(view.error.is_none());
}

#[test]
fn identity_reopen_preserves_validated_deferral_without_tracked_ownership() {
    use crate::vad::PublicationMode::ReopenOrAdopt;
    let mut lifecycle = Lifecycle::new(Fake {
        defer_create: true,
        ..Fake::default()
    });
    assert_eq!(
        lifecycle.create_identity(spec(), ReopenOrAdopt).unwrap(),
        VadExportCreateStatus::Deferred
    );
    assert!(lifecycle.poll().is_empty());
    lifecycle.control.defer_create = false;
    assert_eq!(
        lifecycle.create_identity(spec(), ReopenOrAdopt).unwrap(),
        VadExportCreateStatus::Accepted
    );
    assert_eq!(lifecycle.control.identity_modes, [ReopenOrAdopt; 2]);
    assert_eq!(lifecycle.control.creates, [spec(), spec()]);
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Present
    );
}

#[test]
fn uncertain_create_is_tracked_and_never_retried_as_absent() {
    let mut lifecycle = Lifecycle::new(Fake {
        fail_create: true,
        ..Fake::default()
    });
    assert!(lifecycle.create(spec()).is_err());
    assert!(lifecycle.create(spec()).is_err());
    let views = lifecycle.poll();
    assert_eq!(views.len(), 1);
    assert!(views[0].snapshot.is_none());
    assert!(views[0].error.is_some());
    assert_eq!(lifecycle.control.creates.len(), 1);
}

#[test]
fn invalid_names_are_rejected_before_reserving_native_ownership() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    for name in [
        "".into(),
        "line\nbreak".into(),
        "x".repeat(64),
        "\u{1f3b5}".repeat(32),
    ] {
        let mut invalid = spec();
        invalid.name = name;
        assert!(lifecycle.create(invalid).is_err());
        assert!(lifecycle.endpoints.is_empty());
        assert!(lifecycle.control.creates.is_empty());
    }
    let mut valid = spec();
    valid.name = "x".repeat(63);
    lifecycle.create(valid).unwrap();
    assert_eq!(lifecycle.control.creates.len(), 1);
}

#[test]
fn worker_activation_never_opens_and_revoked_gate_close_resets_carrier() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission.clone());
    session.active.store(true, Ordering::Release);
    let mut control = Fake::default();
    let previous = control.current;
    let (current, changed) =
        super::super::transport::poll(&mut control, previous, &session).unwrap();
    assert!(!changed);
    assert!(!current.gate_open());
    assert!(control.gates.is_empty());
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 0);

    control.current = snapshot(PdoState::Present, 3, 5, true);
    let (current, changed) =
        super::super::transport::poll(&mut control, current, &session).unwrap();
    assert!(changed);
    assert!(!current.gate_open());
    assert_eq!(control.gates, vec![false]);
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 1);
    assert_eq!(session.producer_quiesced_epoch.load(Ordering::Acquire), 0);
    assert_eq!(session.consumer_quiesced_epoch.load(Ordering::Acquire), 0);
    // Observation requests a reset; neither a control query nor gate closure
    // proves that a concurrent PCM publication and consumer discard finished.
}

#[test]
fn first_gate_admission_does_not_count_as_transport_recovery() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission.clone());
    session.active.store(true, Ordering::Release);
    let ticket = admission.set(Some(9));
    session.admitted_ticket.store(ticket, Ordering::Release);
    session.admitted_revision.store(9, Ordering::Release);
    let mut control = Fake {
        current: snapshot(PdoState::Present, 3, 5, false),
        ..Default::default()
    };
    let previous = control.current;
    control.current = snapshot(PdoState::Present, 3, 6, true);

    let (current, changed) =
        super::super::transport::poll(&mut control, previous, &session).unwrap();

    assert!(!changed, "initial admission is not recovery");
    assert!(current.gate_open());
    assert!(session.admitted());
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 0);
    assert_eq!(session.telemetry.snapshot().recovery_events, 0);
}

#[test]
fn first_stream_start_after_gate_admission_does_not_count_as_recovery() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission.clone());
    session.active.store(true, Ordering::Release);
    let ticket = admission.set(Some(9));
    session.admitted_ticket.store(ticket, Ordering::Release);
    session.admitted_revision.store(9, Ordering::Release);
    let mut control = Fake {
        current: snapshot_native(
            PdoState::Present,
            4,
            8,
            false,
            11,
            (StreamState::Paused, true, true),
        ),
        ..Default::default()
    };
    let previous = control.current;
    control.current = snapshot_native(
        PdoState::Present,
        5,
        9,
        true,
        11,
        (StreamState::Running, true, true),
    );

    let (current, changed) = super::super::transport::poll_with_started_transport(
        &mut control,
        previous,
        &session,
        false,
    )
    .unwrap();

    assert!(!changed, "first stream start is not recovery");
    assert!(current.gate_open());
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 0);
    assert_eq!(session.telemetry.snapshot().recovery_events, 0);
}

#[test]
fn stream_restart_revokes_worker_and_waits_for_lifecycle_readmission() {
    let admission = Arc::new(Admission::new());
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    lifecycle
        .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
        .unwrap();
    let mut current = lifecycle.control.current;

    // Another native client generation can publish after each QUERY. A
    // competing worker close would fail its gate comparison.
    lifecycle.control.fail_close = true;
    for (stream, gate) in [(4, 8), (5, 11)] {
        lifecycle.control.current = snapshot(PdoState::Present, stream, gate, true);
        let (observed, changed) =
            transport::poll(&mut lifecycle.control, current, &session).unwrap();
        assert!(changed);
        assert!(observed.gate_open());
        assert!(!session.admitted());
        assert!(session.prepared());
        assert!(!transport::playback_ready(observed, &session, true));
        current = observed;
    }
    assert_eq!(
        transport::poll(&mut lifecycle.control, current, &session).unwrap(),
        (current, false)
    );
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 2);
    assert_eq!(lifecycle.control.gates, [true]);

    lifecycle.control.fail_close = false;
    let closed = lifecycle.poll()[0].snapshot.unwrap();
    assert!(!closed.gate_open());
    assert!(!session.admitted());
    lifecycle
        .gate(id(), stamp(closed), true, 9, ticket, &admission)
        .unwrap();
    assert!(session.admitted());
    assert_eq!(lifecycle.control.gates, [true, false, true]);
}

#[test]
fn native_carriers_cover_resampled_blocks_and_reject_invalid_preparation() {
    let request = VirtualBoundaryRequest {
        endpoint_id: id(),
        channels: 2,
        engine_sample_rate: 44_100,
        max_block_frames: 4096,
        max_demand_frames: 4096,
        buffer: Default::default(),
        audio_byte_budget: 1 << 20,
        owner_generation: 1,
    };
    for rate in [44_100, 48_000, 96_000] {
        let request = VirtualBoundaryRequest {
            engine_sample_rate: rate,
            ..request
        };
        let capacity = carrier_capacity(request).unwrap();
        let required = (4096_u64 * 48_000).div_ceil(u64::from(rate)) as usize + 32;
        assert!(capacity >= required);
        assert!(capacity >= crate::vad::MAX_PACKET_FRAMES as usize);
    }
    for invalid in [
        VirtualBoundaryRequest {
            channels: 0,
            ..request
        },
        VirtualBoundaryRequest {
            channels: 3,
            ..request
        },
        VirtualBoundaryRequest {
            engine_sample_rate: 0,
            ..request
        },
        VirtualBoundaryRequest {
            engine_sample_rate: 96_001,
            ..request
        },
        VirtualBoundaryRequest {
            max_block_frames: 0,
            ..request
        },
        VirtualBoundaryRequest {
            max_block_frames: usize::MAX,
            ..request
        },
        VirtualBoundaryRequest {
            audio_byte_budget: 0,
            ..request
        },
    ] {
        assert!(carrier_capacity(invalid).is_err());
    }
}

#[test]
fn accepted_create_must_be_observed_present_and_old_keys_cannot_open_replacement() {
    let mut lifecycle = Lifecycle::new(Fake {
        creating: true,
        ..Default::default()
    });
    lifecycle.create(spec()).unwrap();
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Creating
    );
    let admission = Arc::new(Admission::new());
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
            .is_err()
    );
    assert!(lifecycle.control.gates.is_empty());
    lifecycle.control.current = snapshot(PdoState::Present, 3, 5, false);
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Present
    );
    session.drained.store(true, Ordering::Release);
    lifecycle.retire(id(), [11, 7, 11, 3, 5]).unwrap();
    lifecycle.control.current = snapshot(PdoState::Removed, 3, 5, false);
    lifecycle.poll();
    lifecycle.control.creating = false;
    lifecycle.create(spec()).unwrap();
    prepared(&mut lifecycle, admission.clone());
    assert!(
        lifecycle
            .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
            .is_err()
    );
    assert!(lifecycle.control.gates.is_empty());
}

#[test]
fn failed_observation_revokes_session_and_removal_retries_only_with_drain() {
    let admission = Arc::new(Admission::new());
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    lifecycle
        .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
        .unwrap();
    lifecycle.control.fail_query = true;
    let views = lifecycle.poll();
    assert!(views[0].error.is_some());
    assert!(!session.admitted());
    lifecycle.control.fail_query = false;
    lifecycle.control.current = snapshot(PdoState::Present, 3, 6, false);
    lifecycle.control.fail_remove = true;
    session.drained.store(true, Ordering::Release);
    lifecycle.poll();
    assert!(lifecycle.retire(id(), [11, 7, 11, 3, 6]).is_err());
    let calls = lifecycle.control.remove_calls;
    lifecycle.control.fail_remove = false;
    assert!(lifecycle.poll()[0].removing);
    assert_eq!(lifecycle.control.remove_calls, calls + 1);
    assert_eq!(
        lifecycle.poll()[0].snapshot.unwrap().state(),
        PdoState::Removing
    );
}

#[test]
fn query_failure_marks_cached_diagnostics_without_relabeling_preparation_refusal() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let admission = Arc::new(Admission::new());
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    lifecycle
        .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
        .unwrap();
    session.telemetry.submission_attempt(128, 64);
    session.telemetry.submission_accepted();
    let previous = lifecycle.poll().remove(0);
    assert_eq!(
        previous.diagnostic_provenance,
        VadExportDiagnosticProvenance::Fresh
    );
    assert_eq!(previous.telemetry.unwrap().submission_attempts, 1);
    assert!(session.admitted());

    // A drained worker leaves exactly the summary retained by the real poll.
    session.drained.store(true, Ordering::Release);
    lifecycle.control.fail_query = true;
    let failed = lifecycle.poll().remove(0);
    assert_eq!(
        failed.diagnostic_provenance,
        VadExportDiagnosticProvenance::CachedAfterQueryFailure
    );
    assert_eq!(failed.snapshot, previous.snapshot);
    assert_eq!(failed.telemetry, previous.telemetry);
    assert!(failed.error.is_some());
    assert!(!session.admitted());
    let observation = VadExportObservation::from(failed);
    assert_eq!(
        observation.diagnostic_provenance,
        VadExportDiagnosticProvenance::CachedAfterQueryFailure
    );
    assert_eq!(observation.telemetry, previous.telemetry);

    lifecycle.control.fail_query = false;
    lifecycle.control.current = snapshot_native_with_status(
        PdoState::Present,
        3,
        5,
        false,
        11,
        (StreamState::Closed, true, false),
        0xc000_000d,
    );
    let fresh = lifecycle.poll().remove(0);
    assert_eq!(
        fresh.diagnostic_provenance,
        VadExportDiagnosticProvenance::Fresh
    );
    assert_eq!(fresh.snapshot.unwrap().last_status(), 0xc000_000d);
    assert!(fresh.error.is_some());
    assert_eq!(fresh.telemetry, previous.telemetry);
    assert_eq!(
        VadExportObservation::from(fresh).diagnostic_provenance,
        VadExportDiagnosticProvenance::Fresh
    );
}

#[test]
fn drained_worker_retention_keeps_tail_counters_when_completion_races_snapshot() {
    use std::sync::mpsc;

    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, Arc::new(Admission::new()));
    let worker_state = session.clone();
    let (finish_tx, finish_rx) = mpsc::sync_channel(1);
    let (drained_tx, drained_rx) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        worker_state.telemetry.submission_attempt(128, 64);
        worker_state.telemetry.submission_accepted();
        worker_state.telemetry.driver_drop();
        worker_state.telemetry.quota_drop();
        worker_state.telemetry.carrier_drop();
        worker_state.telemetry.stale_packet();
        worker_state.telemetry.sequence_gap(3);
        worker_state.telemetry.completion_at(128, 200);
        worker_state.telemetry.completion_at(128, 100);
        worker_state.telemetry.epoch_reset(7);
        worker_state.telemetry.recovery();
        worker_state.drained.store(true, Ordering::Release);
        drained_tx.send(()).unwrap();
    });
    // Finish after the first snapshot was copied but before poll can decide
    // whether to discard the session. Both waits are finite, not timed sleeps.
    super::super::AFTER_TELEMETRY_SNAPSHOT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            finish_tx.send(()).unwrap();
            drained_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
    });
    lifecycle.poll();
    worker.join().unwrap();
    assert_eq!(lifecycle.endpoints[&id()].sessions.len(), 1);
    let final_snapshot = session.telemetry_snapshot();
    assert_eq!(final_snapshot.silence_frames, 64);
    assert_eq!(final_snapshot.dropped_packets, 3);
    assert_eq!(final_snapshot.missing_sequence_slots, 3);
    assert_eq!(final_snapshot.completion_clock_regressions, 1);
    let retained = lifecycle.poll().remove(0);
    assert_eq!(retained.telemetry, Some(final_snapshot));
    assert!(lifecycle.endpoints[&id()].sessions.is_empty());
    assert!(!retained.transport_prepared);
    assert_eq!(lifecycle.poll()[0].telemetry, Some(final_snapshot));
}

#[test]
fn drained_worker_retention_reaps_after_completion_even_when_query_fails() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, Arc::new(Admission::new()));
    session.telemetry.submission_attempt(128, 32);
    session.telemetry.driver_drop();
    session.drained.store(true, Ordering::Release);
    let final_snapshot = session.telemetry_snapshot();
    lifecycle.control.fail_query = true;
    let failed = lifecycle.poll().remove(0);
    assert!(lifecycle.endpoints[&id()].sessions.is_empty());
    assert_eq!(failed.telemetry, Some(final_snapshot));
    assert_eq!(
        failed.diagnostic_provenance,
        VadExportDiagnosticProvenance::CachedAfterQueryFailure
    );
    lifecycle.control.fail_query = false;
    lifecycle.control.current = snapshot(PdoState::Removed, 3, 5, false);
    let removed = lifecycle.poll().remove(0);
    assert_eq!(removed.snapshot.unwrap().state(), PdoState::Removed);
    assert_eq!(removed.telemetry, Some(final_snapshot));
}

#[test]
fn drained_worker_retention_shared_reaper_keeps_running_and_retains_completed() {
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, Arc::new(Admission::new()));
    let record = lifecycle.endpoints.get_mut(&id()).unwrap();
    // Endpoint preparation and poll use this same control-side reaper.
    record.reap_sessions();
    assert_eq!(record.sessions.len(), 1);
    session.telemetry.carrier_drop();
    session.telemetry.sequence_gap(2);
    session.drained.store(true, Ordering::Release);
    record.reap_sessions();
    assert!(record.sessions.is_empty());
    assert_eq!(record.telemetry, Some(session.telemetry_snapshot()));
    assert_eq!(record.telemetry.unwrap().carrier_dropped_packets, 1);
    record.reap_sessions();
    assert_eq!(record.telemetry, Some(session.telemetry_snapshot()));
}

#[test]
fn pcm_cancellation_rebuilds_on_epoch_change_but_same_epoch_fault_is_fatal() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission.clone());
    session.active.store(true, Ordering::Release);
    session
        .admitted_ticket
        .store(admission.set(Some(9)), Ordering::Release);
    session.admitted_revision.store(9, Ordering::Release);
    let previous = snapshot(PdoState::Present, 3, 5, true);
    let mut control = Fake {
        current: previous,
        ..Default::default()
    };
    assert!(
        super::super::transport::after_io_error(
            &mut control,
            previous,
            &session,
            unavailable("native PCM fault"),
        )
        .is_err()
    );
    control.current = snapshot(PdoState::Present, 4, 6, false);
    let current = super::super::transport::after_io_error(
        &mut control,
        previous,
        &session,
        BackendError::Cancelled,
    )
    .unwrap();
    assert_eq!(current.stream_generation(), 4);
    assert!(!current.gate_open());
    assert_eq!(session.reset_epoch.load(Ordering::Acquire), 1);
}

#[test]
fn pcm_cancel_paused_same_stream_recovers_only_after_published_epoch_fence() {
    for (previous_epoch, gate_epoch, open) in [
        (5, 5, true),
        (5, 6, true),
        (6, 6, true),
        (u64::MAX, u64::MAX, false),
    ] {
        let admission = Arc::new(Admission::new());
        let session = SessionState::new(admission.clone());
        session.active.store(true, Ordering::Release);
        session
            .admitted_ticket
            .store(admission.set(Some(9)), Ordering::Release);
        session.admitted_revision.store(9, Ordering::Release);
        let previous = snapshot(PdoState::Present, 3, previous_epoch, true);
        let current = snapshot_native(
            PdoState::Present,
            3,
            gate_epoch,
            open,
            11,
            (StreamState::Paused, true, true),
        );
        let mut control = Fake {
            current,
            ..Default::default()
        };
        let result = super::super::transport::after_io_error(
            &mut control,
            previous,
            &session,
            BackendError::Cancelled,
        );
        if gate_epoch == previous.gate_epoch() && open {
            assert_eq!(result, Err(BackendError::Cancelled));
        } else {
            assert_eq!(result, Ok(current));
        }
        assert_eq!(
            session.reset_epoch.load(Ordering::Acquire),
            u64::from(gate_epoch != previous.gate_epoch()),
        );
        assert!(
            session.admitted(),
            "a pause fence does not fabricate revocation"
        );
        assert!(!session.drained.load(Ordering::Acquire));
        assert!(
            control.gates.is_empty(),
            "observation does not mutate the gate"
        );
    }
}

#[test]
fn pcm_cancel_active_same_stamp_pause_closed_and_running_abort_stay_fatal() {
    for stream_state in [
        StreamState::Paused,
        StreamState::Closed,
        StreamState::Running,
    ] {
        let admission = Arc::new(Admission::new());
        let session = SessionState::new(admission.clone());
        session.active.store(true, Ordering::Release);
        session
            .admitted_ticket
            .store(admission.set(Some(9)), Ordering::Release);
        session.admitted_revision.store(9, Ordering::Release);
        let previous = snapshot(PdoState::Present, 3, 5, true);
        let current = snapshot_native(
            PdoState::Present,
            3,
            5,
            true,
            11,
            (stream_state, true, true),
        );
        let mut control = Fake {
            current,
            ..Default::default()
        };
        let result = super::super::transport::after_io_error(
            &mut control,
            previous,
            &session,
            BackendError::Cancelled,
        );
        assert!(
            matches!(result, Err(BackendError::Cancelled)),
            "native state alone does not prove stop intent: {stream_state:?}"
        );
        assert!(
            !session.drained.load(Ordering::Acquire),
            "retirement still has to drain requests"
        );
        assert_eq!(
            session.reset_epoch.load(Ordering::Acquire),
            0,
            "Pause is not a fabricated epoch"
        );
    }
}

#[test]
fn pcm_cancel_shutdown_race_needs_no_error_recovery_query_but_still_needs_drain() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission);
    session.active.store(true, Ordering::Release);
    session.cancel.store(true, Ordering::Release);
    let previous = snapshot(PdoState::Present, 3, 5, true);
    let mut control = Fake {
        fail_query: true,
        ..Default::default()
    };
    assert_eq!(
        super::super::transport::after_io_error(
            &mut control,
            previous,
            &session,
            BackendError::Cancelled,
        )
        .unwrap(),
        previous,
    );
    assert!(!session.drained.load(Ordering::Acquire));
    assert!(
        control.gates.is_empty(),
        "worker-exit gate close remains mandatory"
    );
}

#[test]
fn pcm_cancel_revoked_admission_closes_gate_without_claiming_a_drained_session() {
    let admission = Arc::new(Admission::new());
    let session = SessionState::new(admission.clone());
    session.active.store(true, Ordering::Release);
    session
        .admitted_ticket
        .store(admission.set(Some(9)), Ordering::Release);
    session.admitted_revision.store(9, Ordering::Release);
    admission.set(None);
    let previous = snapshot(PdoState::Present, 3, 5, true);
    let mut control = Fake {
        current: previous,
        ..Default::default()
    };
    let current = super::super::transport::after_io_error(
        &mut control,
        previous,
        &session,
        BackendError::Cancelled,
    )
    .unwrap();
    assert!(!current.gate_open());
    assert_eq!(control.gates, [false]);
    assert!(!session.drained.load(Ordering::Acquire));
}

#[test]
fn pcm_cancel_active_query_failure_and_prior_worker_failure_stay_visible_on_join() {
    let admission = Arc::new(Admission::new());
    let state = Arc::new(SessionState::new(admission.clone()));
    state.active.store(true, Ordering::Release);
    state
        .admitted_ticket
        .store(admission.set(Some(9)), Ordering::Release);
    state.admitted_revision.store(9, Ordering::Release);
    let previous = snapshot(PdoState::Present, 3, 5, true);
    let mut control = Fake {
        current: previous,
        fail_query: true,
        ..Default::default()
    };
    let error = super::super::transport::after_io_error(
        &mut control,
        previous,
        &state,
        BackendError::Cancelled,
    )
    .unwrap_err();
    assert_eq!(error, unavailable("QUERY timeout"));
    *state.failure.lock().unwrap() = Some(error.clone());
    state.status.store(2, Ordering::Release);
    let session = Box::new(VadSession {
        state: state.clone(),
        worker: None,
        capture: None,
        output_capture: None,
    });
    assert_eq!(session.stop_and_join(), Err(error));
    assert!(state.cancel.load(Ordering::Acquire));
    assert!(!state.drained.load(Ordering::Acquire));
}

#[test]
fn pcm_terminal_fault_observes_once_before_cleanup_without_recovery_or_error_replacement() {
    for situation in 0..7 {
        let admission = Arc::new(Admission::new());
        let session = SessionState::new(admission.clone());
        session.active.store(true, Ordering::Release);
        session
            .admitted_ticket
            .store(admission.set(Some(9)), Ordering::Release);
        session.admitted_revision.store(9, Ordering::Release);
        let previous = snapshot(PdoState::Present, 3, 5, true);
        let mut control = Fake {
            current: previous,
            ..Default::default()
        };
        match situation {
            0 => session.cancel.store(true, Ordering::Release),
            1 => session.revoke(),
            2 => control.current = snapshot(PdoState::Present, 4, 6, false),
            3 => control.fail_query = true,
            5 => control.current = snapshot(PdoState::Present, 3, 6, true),
            6 => {
                control.current = snapshot_native(
                    PdoState::Present,
                    3,
                    6,
                    true,
                    11,
                    (StreamState::Paused, true, true),
                );
            }
            _ => {}
        }
        let admitted = session.admitted();
        let error = unavailable("GetOverlappedResult(VAD PCM): 0x8007051A");
        let result = super::super::transport::after_io_error(
            &mut control,
            previous,
            &session,
            error.clone(),
        );
        assert_eq!(
            result,
            Err(error),
            "diagnostics cannot replace the PCM fault"
        );
        assert_eq!(control.query_calls, 1, "one bounded same-file observation");
        assert!(
            control.gates.is_empty(),
            "do not use the mutating recovery poll"
        );
        assert_eq!(session.admitted(), admitted);
        assert_eq!(session.reset_epoch.load(Ordering::Acquire), 0);
        assert_eq!(session.telemetry_snapshot().epoch_resets, 0);
        assert_eq!(session.telemetry_snapshot().recovery_events, 0);
        assert!(!session.drained.load(Ordering::Acquire));
    }
}

#[test]
fn pcm_cancel_does_not_hide_distinct_io_fault_when_stopped_revoked_or_epoch_changes() {
    for situation in 0..4 {
        let admission = Arc::new(Admission::new());
        let session = SessionState::new(admission.clone());
        session.active.store(true, Ordering::Release);
        session
            .admitted_ticket
            .store(admission.set(Some(9)), Ordering::Release);
        session.admitted_revision.store(9, Ordering::Release);
        let previous = snapshot(PdoState::Present, 3, 5, true);
        let mut current = previous;
        match situation {
            0 => session.cancel.store(true, Ordering::Release),
            1 => session.revoke(),
            2 => {
                current = snapshot_native(
                    PdoState::Present,
                    3,
                    5,
                    true,
                    11,
                    (StreamState::Paused, true, true),
                )
            }
            _ => current = snapshot(PdoState::Present, 4, 6, false),
        }
        let mut control = Fake {
            current,
            ..Default::default()
        };
        let error = unavailable("distinct PCM device failure");
        assert_eq!(
            super::super::transport::after_io_error(
                &mut control,
                previous,
                &session,
                error.clone(),
            ),
            Err(error),
        );
        assert!(!session.drained.load(Ordering::Acquire));
    }
}

#[test]
fn stopped_and_drained_sessions_leave_native_endpoints_present_but_closed() {
    let admission = Arc::new(Admission::new());
    let mut lifecycle = Lifecycle::new(Fake::default());
    lifecycle.create(spec()).unwrap();
    let session = prepared(&mut lifecycle, admission.clone());
    let ticket = admission.set(Some(9));
    lifecycle
        .gate(id(), [11, 7, 11, 3, 5], true, 9, ticket, &admission)
        .unwrap();
    admission.set(None);
    let view = lifecycle.poll().remove(0);
    assert_eq!(view.snapshot.unwrap().state(), PdoState::Present);
    assert!(!view.snapshot.unwrap().gate_open());
    assert_eq!(lifecycle.control.remove_calls, 0);
    session.drained.store(true, Ordering::Release);
    // Even a last-known open gate after worker failure must be revoked.
    lifecycle.control.current = snapshot(PdoState::Present, 3, 7, true);
    assert!(!lifecycle.poll()[0].snapshot.unwrap().gate_open());
    assert_eq!(lifecycle.control.remove_calls, 0);
}

#[test]
fn dropping_prepared_session_before_attachment_cancels_and_joins_worker() {
    let state = Arc::new(SessionState::new(Arc::new(Admission::new())));
    let worker_state = state.clone();
    let worker = thread::spawn(move || {
        while !worker_state.cancel.load(Ordering::Acquire) {
            thread::park_timeout(Duration::from_millis(1));
        }
        worker_state.drained.store(true, Ordering::Release);
    });
    drop(VadSession {
        state: state.clone(),
        worker: Some(worker),
        capture: None,
        output_capture: None,
    });
    assert!(state.cancel.load(Ordering::Acquire));
    assert!(state.drained.load(Ordering::Acquire));
}
