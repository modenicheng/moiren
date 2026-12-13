//! Synchronous driver fixture shared with the desktop reduction monitor test.
use super::*;
use crate::service::test_backend::{FakeBackend, State};
use moiren_core::graph::NodeKind;

pub struct Rig {
    pub(super) driver: ManagedDriver,
    pub c: ServiceContext,
    pub(super) pool: JobPool,
    pub state: Arc<State>,
}

impl Default for Rig {
    fn default() -> Self {
        let backend = FakeBackend::default();
        let state = backend.0.clone();
        let driver = ManagedDriver::new(move |_| Ok(Box::new(backend.clone())));
        Self {
            driver,
            c: ServiceContext::default(),
            pool: JobPool::new().unwrap(),
            state,
        }
    }
}

impl Rig {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn request(&mut self, request: AppRequest) {
        self.driver.request(&mut self.c, &mut self.pool, request);
    }
    pub fn tick(&mut self) {
        self.tick_with_budget(RoundBudget::default());
    }
    pub(super) fn tick_with_budget(&mut self, budget: RoundBudget) {
        self.driver.poll(&mut self.c, &mut self.pool, budget);
        self.c.dispatch(&mut self.pool);
        std::thread::sleep(Duration::from_millis(2));
    }
    pub(super) fn wait(&mut self, predicate: impl Fn(&Self) -> bool) {
        self.wait_with_budget(predicate, RoundBudget::default());
    }
    pub(super) fn wait_with_budget(
        &mut self,
        predicate: impl Fn(&Self) -> bool,
        budget: RoundBudget,
    ) {
        // Generous slack: the rig polls a 2 ms cadence, so progress normally
        // lands in milliseconds; the margin only matters when a loaded CI
        // runner starves the rig's threads for seconds at a time.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !predicate(self) {
            assert!(
                Instant::now() < deadline,
                "phase {:?}, graph {:?}",
                self.c.core.phase(),
                self.c.graph.snapshot()
            );
            self.tick_with_budget(budget);
        }
    }
    pub fn start(&mut self) {
        self.request(AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
            output_endpoint_id: "output".into(),
            gain: 1.0,
            pan: 0.0,
            max_block_frames: 256,
        }));
        self.wait(|r| r.c.core.phase() == SessionPhase::Running);
    }
    #[cfg(test)]
    pub(super) fn confirmation_revision(&self) -> Option<(u64, u64)> {
        self.driver
            .confirm_parameters
            .map(|confirmation| (confirmation.revision, confirmation.host_revision))
    }
    #[cfg(test)]
    pub(super) fn sample(&self) -> f64 {
        f64::from_bits(self.state.last_sample.load(Ordering::SeqCst))
    }
    pub fn node(&self, kind: NodeKind) -> moiren_core::graph::NodeId {
        self.c
            .graph
            .snapshot()
            .graph
            .nodes()
            .iter()
            .find(|n| n.kind() == kind)
            .unwrap()
            .id()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.c.core.begin_exit();
        self.driver.begin_exit(&mut self.c, &mut self.pool);
        self.wait(|r| r.driver.is_drained() && r.pool.is_idle() && r.c.pending_jobs() == 0);
    }
}
