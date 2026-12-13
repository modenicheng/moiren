//! Snapshot contracts used across the service boundary.
#![forbid(unsafe_code)]

use moiren_app_model::TrackAnalysis;
use std::sync::Arc;

#[test]
fn a_replaced_analysis_invalidates_the_snapshot_even_for_identical_peaks() {
    let peaks: Arc<[u8]> = Arc::from([0, 96, 255]);
    let old = TrackAnalysis::new(1, None, Arc::clone(&peaks), None);
    let replacement = TrackAnalysis::new(2, None, peaks, None);
    assert_ne!(old, replacement);
}
