//! Unit tests for the media transport: gate semantics, whole-frame service,
//! the drain protocol, and allocation-free realtime reads.
//!
//! The counting allocator at the bottom of this file is compiled into this
//! library's test binary only; every other test binary keeps its own allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64},
    },
};

use rtrb::RingBuffer;

use super::{MediaControl, MediaFeed, MediaGate, MediaSettings, MediaSource, media_source};
use crate::{
    boundary::{BoundaryReport, RtAudioSource},
    buffer::{AudioBlockMut, BufferArena, BufferSlotLayout, PortAccess, ProcessIo, WritePorts},
    processor::{ProcessContext, ProcessorError, builtin::MAX_CHANNELS},
    sample::ProcessingSample,
};

fn settings(buffer_frames: usize) -> MediaSettings {
    MediaSettings { buffer_frames }
}

fn pair(channels: usize, buffer_frames: usize) -> (MediaSource, MediaFeed) {
    media_source(channels, settings(buffer_frames)).expect("valid media transport")
}

/// Asserts the ring accepts every sample of the interleaved buffer.
fn push_all(feed: &mut MediaFeed, samples: &[f32]) {
    assert_eq!(feed.push_interleaved(samples), samples.len());
}

/// Prepares a zeroed planar output of `frames` frames and runs `body` with the
/// exclusive output ports, mirroring how a plan supplies a source's block.
fn with_prepared_output<S: ProcessingSample, R>(
    source: &mut MediaSource,
    frames: usize,
    body: impl FnOnce(&mut MediaSource, &ProcessContext, &mut WritePorts<'_, S>) -> R,
) -> R {
    let channels = RtAudioSource::<S>::channel_count(source);
    let mut arena = BufferArena::<S>::new(
        &[BufferSlotLayout {
            channels,
            capacity_frames: frames,
        }],
        channels * frames * size_of::<S>(),
    )
    .unwrap();
    let slot = arena.slot(0).expect("one prepared slot");
    let access = arena
        .prepare_io(&[PortAccess::Write { port: 0, slot }])
        .unwrap();
    let ctx = ProcessContext {
        timeline_epoch: 1,
        timeline_start: 0,
        frames,
        processing_sr: 48_000.0,
    };
    arena
        .with_io(&access, 0..frames, |io| {
            let ProcessIo::Separate { mut outputs, .. } = io else {
                panic!("expected a separate prepared output");
            };
            body(source, &ctx, &mut outputs)
        })
        .unwrap()
}

/// Copies the block content out as f64 planes. `read` consumes its moved block
/// view, so the caller re-borrows the ports for a second exclusive view.
fn collect_planes<S: ProcessingSample>(block: &mut AudioBlockMut<'_, S>) -> Vec<Vec<f64>> {
    (0..block.channel_count())
        .map(|channel| {
            block
                .channel(channel)
                .iter()
                .map(|sample| sample.to_f64())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// One ordinary `read` over a fresh zeroed block; returns the report and the
/// block content as f64 planes.
fn read_planes<S: ProcessingSample>(
    source: &mut MediaSource,
    frames: usize,
) -> (BoundaryReport, Vec<Vec<f64>>) {
    with_prepared_output::<S, _>(source, frames, |source, ctx, outputs| {
        let report = source.read(ctx, outputs.get_mut(0).expect("one prepared output"));
        let planes = collect_planes(&mut outputs.get_mut(0).expect("one prepared output"));
        (report, planes)
    })
}

/// One `read` under the counting allocator: only the realtime call is
/// measured, arena preparation and result collection stay outside the span.
fn assert_read_allocates_nothing<S: ProcessingSample>(
    source: &mut MediaSource,
    frames: usize,
) -> (BoundaryReport, Vec<Vec<f64>>) {
    with_prepared_output::<S, _>(source, frames, |source, ctx, outputs| {
        let report = assert_allocates_nothing(|| {
            source.read(ctx, outputs.get_mut(0).expect("one prepared output"))
        });
        let planes = collect_planes(&mut outputs.get_mut(0).expect("one prepared output"));
        (report, planes)
    })
}

#[test]
fn factory_rejects_invalid_channels_settings_and_oversized_queues() {
    for channels in [0, MAX_CHANNELS + 1, usize::MAX] {
        assert!(
            matches!(
                media_source(channels, MediaSettings::default()),
                Err(ProcessorError::InvalidIo)
            ),
            "channels {channels} must be rejected"
        );
    }
    for buffer_frames in [0, 1_023, MediaSettings::MAX_BUFFER_FRAMES + 1, usize::MAX] {
        assert!(!settings(buffer_frames).valid());
        assert!(matches!(
            media_source(1, settings(buffer_frames)),
            Err(ProcessorError::InvalidIo)
        ));
    }
    // The factory also bounds total queue storage independently of the
    // per-dimension limits; the widest plan exceeds that bound.
    assert!(matches!(
        media_source(MAX_CHANNELS, settings(MediaSettings::MAX_BUFFER_FRAMES)),
        Err(ProcessorError::InvalidIo)
    ));
}

#[test]
fn factory_builds_matched_endpoints_with_idle_gate() {
    let (source, feed) = pair(2, 1_024);
    assert_eq!(feed.capacity_frames(), 1_024);
    assert_eq!(feed.channels(), 2);
    assert_eq!(feed.free_frames(), 1_024);
    assert_eq!(feed.gate(), MediaGate::Idle);
    assert_eq!(feed.played_frames(), 0);
    assert_eq!(feed.underruns(), 0);
    assert_eq!(RtAudioSource::<f32>::channel_count(&source), 2);
}

#[test]
fn settings_validity_bounds_match_the_documented_range() {
    assert!(MediaSettings::default().valid());
    assert!(settings(1_024).valid());
    assert!(!settings(1_023).valid());
    assert!(settings(MediaSettings::MAX_BUFFER_FRAMES).valid());
    assert!(!settings(MediaSettings::MAX_BUFFER_FRAMES + 1).valid());
}

#[test]
fn push_interleaved_commits_only_whole_frames() {
    let (_source, mut feed) = pair(2, 1_024);
    // Three stereo samples: the trailing lone sample is left unwritten so the
    // ring never holds a torn frame.
    assert_eq!(feed.push_interleaved(&[1.0, -1.0, 0.5]), 2);
    assert_eq!(feed.free_frames(), 1_023);
    assert_eq!(feed.push_interleaved(&[]), 0);
    assert_eq!(feed.free_frames(), 1_023);
}

#[test]
fn idle_and_paused_reads_stay_silent_and_consume_nothing() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25]);
    for gate in [MediaGate::Idle, MediaGate::Paused] {
        feed.set_gate(gate);
        assert_eq!(feed.gate(), gate);
        let (report, planes) = read_planes::<f32>(&mut source, 4);
        assert_eq!(
            report,
            BoundaryReport {
                transferred_frames: 4,
                discontinuity: false,
                xruns: 0,
            },
            "{gate:?} reports full frames"
        );
        assert_eq!(
            planes,
            vec![vec![0.0; 4], vec![0.0; 4]],
            "{gate:?} stays silent"
        );
        assert_eq!(feed.free_frames(), 1_024 - 2, "{gate:?} consumes nothing");
        assert_eq!(
            feed.played_frames(),
            0,
            "{gate:?} never counts played frames"
        );
        assert_eq!(feed.underruns(), 0, "{gate:?} is not a shortfall");
    }
}

fn playing_deinterleaves_exactly<S: ProcessingSample>() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25, 0.25, -0.125]);
    assert_eq!(feed.free_frames(), 1_024 - 3);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = read_planes::<S>(&mut source, 3);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 3,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(
        planes,
        vec![vec![1.0, 0.5, 0.25], vec![-1.0, -0.25, -0.125]],
        "interleaved input must de-interleave into planar output"
    );
    assert_eq!(feed.played_frames(), 3);
    assert_eq!(feed.underruns(), 0);
    assert_eq!(
        feed.free_frames(),
        feed.capacity_frames(),
        "the read consumed exactly the pushed frames"
    );
}

#[test]
fn playing_read_deinterleaves_exactly_for_both_precisions() {
    playing_deinterleaves_exactly::<f32>();
    playing_deinterleaves_exactly::<f64>();
}

#[test]
fn playing_read_tracks_interleaved_order_across_the_ring_wrap() {
    let (mut source, mut feed) = pair(2, 1_024);
    let first: Vec<f32> = (0..1_000).flat_map(|f| [f as f32, -(f as f32)]).collect();
    push_all(&mut feed, &first);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = read_planes::<f32>(&mut source, 976);
    assert_eq!(report.transferred_frames, 976);
    assert_eq!(planes[0][975], 975.0);
    // Only 24 frames remain, sitting at the ring's physical end. Refilling to
    // the brim wraps the write index, so the next read chunk splits into two
    // slices and the strided copy must chain them in interleaved order.
    let second: Vec<f32> = (1_000..2_000)
        .flat_map(|f| [f as f32, -(f as f32)])
        .collect();
    push_all(&mut feed, &second);
    let (report, planes) = read_planes::<f32>(&mut source, 1_000);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 1_000,
            discontinuity: false,
            xruns: 0,
        }
    );
    let expected_left: Vec<f64> = (976..1_976).map(|f| f as f64).collect();
    assert_eq!(planes[0], expected_left);
    assert_eq!(
        planes[1],
        expected_left.iter().map(|left| -left).collect::<Vec<_>>()
    );
    assert_eq!(feed.played_frames(), 976 + 1_000);
    assert_eq!(feed.free_frames(), 1_024 - 24);
}

#[test]
fn starved_playing_read_reports_the_whole_frame_prefix_and_one_underrun() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25, 0.25, -0.125]);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = read_planes::<f32>(&mut source, 8);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 3,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(
        planes,
        vec![
            vec![1.0, 0.5, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0],
            vec![-1.0, -0.25, -0.125, 0.0, 0.0, 0.0, 0.0, 0.0],
        ],
        "only the served prefix is written; the adapter owns the silent tail"
    );
    assert_eq!(feed.underruns(), 1);
    assert_eq!(feed.played_frames(), 3);
    assert_eq!(
        feed.free_frames(),
        feed.capacity_frames(),
        "exactly the available whole frames were served"
    );
}

#[test]
fn partial_trailing_sample_is_never_served_or_consumed() {
    // `push_interleaved` never commits a torn frame, so the ring is loaded by
    // hand to exercise the source's whole-frame defense.
    let (mut tx, rx) = RingBuffer::new(3);
    for sample in [1.0, 2.0, 3.0] {
        tx.push(sample).expect("ring has room");
    }
    let control = Arc::new(MediaControl {
        gate: AtomicU8::new(MediaGate::Playing as u8),
        played_frames: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
    });
    let mut source = MediaSource {
        rx,
        channels: 2,
        control: Arc::clone(&control),
    };
    let feed = MediaFeed {
        tx,
        channels: 2,
        capacity_frames: 1,
        control,
    };
    let (report, planes) = read_planes::<f32>(&mut source, 2);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 1,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(planes, vec![vec![1.0, 0.0], vec![2.0, 0.0]]);
    assert_eq!(feed.played_frames(), 1);
    assert_eq!(
        feed.underruns(),
        1,
        "one frame against a two-frame block is a shortfall"
    );
    assert_eq!(
        source.rx.slots(),
        1,
        "the lone trailing sample stays queued"
    );
    let (report, planes) = read_planes::<f32>(&mut source, 2);
    assert_eq!(report.transferred_frames, 0);
    assert_eq!(planes, vec![vec![0.0; 2], vec![0.0; 2]]);
    assert_eq!(feed.played_frames(), 1);
    assert_eq!(feed.underruns(), 2);
    assert_eq!(
        source.rx.slots(),
        1,
        "the trailing sample is never dequeued"
    );
}

#[test]
fn draining_empties_the_ring_and_reports_full_silent_frames() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25, 0.25, -0.125]);
    feed.set_gate(MediaGate::Draining);
    let (report, planes) = read_planes::<f32>(&mut source, 4);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 4,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(planes, vec![vec![0.0; 4], vec![0.0; 4]]);
    assert_eq!(feed.free_frames(), feed.capacity_frames());
    assert_eq!(feed.played_frames(), 0, "discarded audio is not playback");
    assert_eq!(feed.underruns(), 0);
}

#[test]
fn played_frames_only_accumulate_when_playing_reads_write_samples() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25, 0.25, -0.125, 2.0, -2.0]);
    for gate in [MediaGate::Idle, MediaGate::Paused] {
        feed.set_gate(gate);
        read_planes::<f32>(&mut source, 2);
        read_planes::<f32>(&mut source, 2);
        assert_eq!(feed.played_frames(), 0, "{gate:?} reads never count");
        assert_eq!(
            feed.free_frames(),
            1_024 - 4,
            "{gate:?} preserves the queue"
        );
    }
    feed.set_gate(MediaGate::Draining);
    read_planes::<f32>(&mut source, 2);
    read_planes::<f32>(&mut source, 2);
    assert_eq!(feed.played_frames(), 0, "draining never counts");
    assert_eq!(feed.free_frames(), feed.capacity_frames());
    // Playing against an empty ring writes nothing, so nothing accumulates.
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = read_planes::<f32>(&mut source, 2);
    assert_eq!(report.transferred_frames, 0);
    assert_eq!(planes, vec![vec![0.0; 2], vec![0.0; 2]]);
    assert_eq!(feed.played_frames(), 0);
    assert_eq!(feed.underruns(), 1);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25]);
    let (report, planes) = read_planes::<f32>(&mut source, 2);
    assert_eq!(report.transferred_frames, 2);
    assert_eq!(planes, vec![vec![1.0, 0.5], vec![-1.0, -0.25]]);
    assert_eq!(feed.played_frames(), 2);
}

#[test]
fn drain_protocol_refills_serve_only_fresh_content_from_the_baseline() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25]);
    feed.set_gate(MediaGate::Draining);
    let mut reads = 0;
    while feed.free_frames() != feed.capacity_frames() {
        assert!(reads < 4, "draining never emptied the ring");
        let (report, _) = read_planes::<f32>(&mut source, 8);
        assert_eq!(report.transferred_frames, 8);
        reads += 1;
    }
    // The session's position baseline is read before the gate opens; the
    // source releases played_frames so the fresh span starts exactly here.
    let baseline = feed.played_frames();
    push_all(&mut feed, &[3.0, -3.0, 4.0, -4.0]);
    assert_eq!(feed.played_frames(), baseline);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = read_planes::<f32>(&mut source, 2);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 2,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(planes, vec![vec![3.0, 4.0], vec![-3.0, -4.0]]);
    assert_eq!(feed.played_frames(), baseline + 2);
}

#[test]
fn playing_read_with_data_allocates_nothing() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25]);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = assert_read_allocates_nothing::<f32>(&mut source, 2);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 2,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(planes, vec![vec![1.0, 0.5], vec![-1.0, -0.25]]);
}

#[test]
fn starving_playing_read_allocates_nothing() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0]);
    feed.set_gate(MediaGate::Playing);
    let (report, planes) = assert_read_allocates_nothing::<f32>(&mut source, 4);
    assert_eq!(report.transferred_frames, 1);
    assert_eq!(
        planes,
        vec![vec![1.0, 0.0, 0.0, 0.0], vec![-1.0, 0.0, 0.0, 0.0]]
    );
    assert_eq!(feed.underruns(), 1);
}

#[test]
fn draining_read_allocates_nothing() {
    let (mut source, mut feed) = pair(2, 1_024);
    push_all(&mut feed, &[1.0, -1.0, 0.5, -0.25]);
    feed.set_gate(MediaGate::Draining);
    let (report, planes) = assert_read_allocates_nothing::<f32>(&mut source, 2);
    assert_eq!(
        report,
        BoundaryReport {
            transferred_frames: 2,
            discontinuity: false,
            xruns: 0,
        }
    );
    assert_eq!(planes, vec![vec![0.0; 2], vec![0.0; 2]]);
    assert_eq!(feed.free_frames(), feed.capacity_frames());
}

// A `#[global_allocator]` applies to the whole test binary, so counting is
// thread-local and gated: unrelated tests in this binary, on any thread,
// allocate uncounted. Same shape as the engine integration harness in
// `tests/runtime/allocation.rs` and windows-audio's `alloc_guard.rs`; the
// engine library test target has no other global allocator.
struct CountingAllocator;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static COUNTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}
fn record(allocated: usize, freed: usize) {
    let _ = TRACK.try_with(|track| {
        if track.get() {
            let _ = COUNTS.try_with(|counts| {
                let (allocations, frees) = counts.get();
                counts.set((allocations + allocated, frees + freed));
            });
        }
    });
}
// SAFETY: Every operation forwards the caller's pointer/layout contract to
// `System` unchanged; the TLS bookkeeping never allocates recursively.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(1, 0);
        // SAFETY: forwarding the caller's allocation contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record(0, 1);
        // SAFETY: the pointer originated from this System allocator.
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(1, 1);
        // SAFETY: forwarding the caller's reallocation contract unchanged.
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Asserts `operation` allocated and freed nothing on this thread. A realloc
/// counts as both events; the drop guard re-arms counting off a reused test
/// thread even if `operation` panics.
fn assert_allocates_nothing<R>(operation: impl FnOnce() -> R) -> R {
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            TRACK.with(|track| track.set(false));
        }
    }
    COUNTS.with(|counts| counts.set((0, 0)));
    TRACK.with(|track| track.set(true));
    let stop = Stop;
    let value = operation();
    drop(stop);
    let counts = COUNTS.with(Cell::get);
    assert_eq!(
        counts,
        (0, 0),
        "realtime path allocated or freed: {counts:?}"
    );
    value
}
