use super::super::r#move::QueuedMove;
use super::super::worker::Mailbox;
use super::super::{MoveApplication, MoveFailure};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[test]
fn route_rejects_a_replaced_target_and_a_cancelled_source() {
    let mut state = Mailbox::default();
    let admissions = || vec![("source".into(), [1, 0, 0]), ("target".into(), [2, 0, 0])];
    state.replace_targets(admissions());
    let request = QueuedMove {
        request: MoveApplication {
            token: 1,
            endpoint: "source".into(),
            generation: 1,
            row_key: "application".into(),
            instances: vec!["session".into()],
            target: "target".into(),
            target_identity: [2, 0, 0],
        },
        source: state.targets.admitted["source"],
        target: state.targets.admitted["target"],
        cancel: Arc::new(AtomicBool::new(false)),
    };
    assert_eq!(request.validate(&state), Ok(()));
    state.replace_targets(vec![("source".into(), [1, 0, 0])]);
    state.replace_targets(admissions());
    assert_eq!(request.validate(&state), Err(MoveFailure::TargetChanged));
    request.cancel.store(true, Ordering::Release);
    assert_eq!(request.validate(&state), Err(MoveFailure::SourceChanged));
}
