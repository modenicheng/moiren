use super::policy::Policy;
use super::rows::Admission;
use super::worker::{Endpoint, Mailbox, check_active};
use super::{MoveApplication, MoveFailure, MoveStatus};
use crate::win32_raii::Process;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MOVE_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone)]
pub(super) struct QueuedMove {
    pub(super) request: MoveApplication,
    pub(super) source: Admission,
    pub(super) target: Admission,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct WaitingMove {
    pub(super) request: QueuedMove,
    processes: Vec<Process>,
    baseline: BTreeSet<String>,
    deadline: Instant,
}

impl QueuedMove {
    pub(super) fn validate(&self, state: &Mailbox) -> std::result::Result<(), MoveFailure> {
        if state.stopped
            || self.cancel.load(Ordering::Acquire)
            || state.targets.admitted.get(&self.request.endpoint) != Some(&self.source)
        {
            return Err(MoveFailure::SourceChanged);
        }
        if state.targets.admitted.get(&self.request.target) != Some(&self.target) {
            return Err(MoveFailure::TargetChanged);
        }
        Ok(())
    }
}

pub(super) fn begin_move(
    queued: &QueuedMove,
    endpoints: &mut BTreeMap<String, Endpoint>,
    generation: &mut u64,
    mailbox: &Mutex<Mailbox>,
    policy: &mut Option<Policy>,
    waiting: &[WaitingMove],
) -> std::result::Result<WaitingMove, MoveFailure> {
    let request = &queued.request;
    queued.validate(&mailbox.lock().unwrap())?;
    let source = endpoints
        .get_mut(&request.endpoint)
        .ok_or(MoveFailure::SourceChanged)?;
    source.refresh(&request.endpoint, generation);
    let row = source
        .state
        .rows
        .iter()
        .find(|row| {
            source.state.generation == request.generation
                && row.key == request.row_key
                && row.instances == request.instances
        })
        .ok_or(MoveFailure::SourceChanged)?;
    let subscription = source
        .subscription
        .as_ref()
        .ok_or(MoveFailure::SourceChanged)?;
    let processes = subscription
        .row_processes(row)
        .ok_or(MoveFailure::ProcessChanged)?;
    let source_device = subscription.device.clone();
    if waiting
        .iter()
        .any(|other| other.request.request.row_key == request.row_key)
    {
        return Err(MoveFailure::Busy);
    }
    let target = endpoints
        .get_mut(&request.target)
        .ok_or(MoveFailure::TargetChanged)?;
    target.refresh(&request.target, generation);
    let subscription = target
        .subscription
        .as_ref()
        .ok_or(MoveFailure::TargetChanged)?;
    let baseline = subscription.active_instances(&processes);
    let pids: Vec<_> = processes
        .iter()
        .map(|process| process.identity.pid)
        .collect();
    if policy.is_none() {
        *policy = Some(Policy::open()?);
    }
    policy
        .as_ref()
        .unwrap()
        .set_output(&pids, &request.target, || {
            queued.validate(&mailbox.lock().unwrap())?;
            check_active(&source_device).map_err(|_| MoveFailure::SourceChanged)?;
            check_active(&subscription.device).map_err(|_| MoveFailure::TargetChanged)?;
            validate_processes(&processes)
        })?;
    Ok(WaitingMove {
        request: queued.clone(),
        processes,
        baseline,
        deadline: Instant::now() + MOVE_TIMEOUT,
    })
}

fn validate_processes(processes: &[Process]) -> std::result::Result<(), MoveFailure> {
    if processes
        .iter()
        .any(|process| process.exited().unwrap_or(true))
    {
        return Err(MoveFailure::ProcessChanged);
    }
    Ok(())
}

pub(super) fn observe_move(
    waiting: &WaitingMove,
    endpoints: &BTreeMap<String, Endpoint>,
    mailbox: &Mutex<Mailbox>,
) -> Option<MoveStatus> {
    let queued = &waiting.request;
    if queued.validate(&mailbox.lock().unwrap()).is_err()
        || validate_processes(&waiting.processes).is_err()
    {
        return Some(MoveStatus::Failed(MoveFailure::SavedButUnconfirmed));
    }
    let request = &queued.request;
    let source = endpoints
        .get(&request.endpoint)
        .and_then(|e| e.subscription.as_ref());
    let target = endpoints
        .get(&request.target)
        .and_then(|e| e.subscription.as_ref());
    if let (Some(source), Some(target)) = (source, target)
        && source.active_instances(&waiting.processes).is_empty()
        && waiting.processes.iter().all(|process| {
            target.sessions.iter().any(|(id, session)| {
                !waiting.baseline.contains(id)
                    && session.active
                    && session.matches(&process.identity)
            })
        })
    {
        return Some(MoveStatus::Applied);
    }
    (Instant::now() >= waiting.deadline)
        .then_some(MoveStatus::Failed(MoveFailure::StreamNotObserved))
}
