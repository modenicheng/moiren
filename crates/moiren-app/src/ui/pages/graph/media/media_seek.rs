//! The media card's waveform scrub: a press on the console's waveform strip
//! arms a gesture that retargets as the pointer moves across the strip,
//! dispatches seeks at a fixed pace while it drags, and settles one final
//! seek at release — a press released without crossing the drag threshold
//! is that same single seek. The pacing exists because the engine drains
//! its buffered audio per seek, so a seek per pointer report would only buy
//! silence. The strip's paint (fill, hover and drag previews) lives in
//! `media_live`, which reads the armed gesture per frame.

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::super::*;
use crate::ui::pages::graph::graph_canvas::CanvasFrame;
use crate::ui::pages::graph::graph_canvas_view::WindowAppCallback;

/// The pacing between seeks sent while the pointer drags across the strip.
/// The engine empties roughly 0.7 s of buffered audio per seek, so pacing
/// at 400 ms previews the target without stacking drains.
const SEEK_INTERVAL: Duration = Duration::from_millis(400);

/// How far the pointer must leave the press anchor before the scrub counts
/// as a drag (the track-row reorder's threshold). A release before it is
/// the plain click-to-seek.
const DRAG_THRESHOLD: f32 = 4.;

/// One in-flight scrub on a media card's waveform, held in
/// `shell.graph_gestures.media_seek`.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Gesture {
    pub(in crate::ui) node: moiren_core::graph::NodeId,
    /// Window coordinates of the press.
    pub(in crate::ui) anchor: Point<Pixels>,
    /// The pointer left the press anchor by the drag threshold. A release
    /// before that is a plain click-to-seek.
    pub(in crate::ui) moved: bool,
    /// The position the waveform will jump to, clamped to the track's length.
    pub(in crate::ui) target_ms: u32,
    /// The track's length when the scrub began; the target clamps against it.
    pub(in crate::ui) duration_ms: u32,
    /// When the last seek went out while dragging (the throttle); `None`
    /// until the first one.
    pub(in crate::ui::pages::graph) last_dispatch: Option<Instant>,
}

/// Pure: the pointer's horizontal fraction (`0..=1`) across the waveform
/// strip -> milliseconds, clamped to the track's length. An unknown length
/// never reaches here: the press arms nothing without one.
pub(in crate::ui::pages::graph) fn target_ms(fraction: f32, duration_ms: u32) -> u32 {
    (fraction.clamp(0., 1.) * duration_ms as f32).round() as u32
}

/// Pure: whether this frame should send the next throttled seek while
/// dragging — always yes for the first one, then only once
/// [`SEEK_INTERVAL`] has passed since the previous.
pub(in crate::ui::pages::graph) fn due(now: Instant, last_dispatch: Option<Instant>) -> bool {
    last_dispatch.is_none_or(|last| now.duration_since(last) >= SEEK_INTERVAL)
}

/// A press on the waveform strip (`MediaControl::Seek`), the canvas node
/// the canvas hit resolved.
pub(in crate::ui::pages::graph) struct SeekPress {
    pub node: moiren_core::graph::NodeId,
}

/// A waveform press: the card is selected first (like any card control),
/// then the scrub arms — or not, when the snapshot has no track length to
/// seek against. No seek goes out here: the release decides click versus
/// drag and dispatches there.
pub(in crate::ui::pages::graph) fn press(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<SeekPress>> {
    let this = this.clone();
    Rc::new(move |press, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window) {
                return;
            }
            // A card control press selects its card; `select_node` is
            // deliberately not called — it would arm a card drag under the
            // same press (the row handle's rule).
            shell.selection.nodes.clear();
            shell.selection.nodes.insert(press.node);
            shell.selection.node = Some(press.node);
            shell.selection.route = None;
            // The scrub needs a length to seek against: without one (the
            // snapshot has not spoken about this node, or the track carries
            // none) the selection stands and nothing arms.
            let Some(duration_ms) = shell
                .state
                .read(cx)
                .snapshot
                .media
                .iter()
                .find(|entry| entry.node == press.node)
                .and_then(|entry| entry.duration_ms)
            else {
                cx.notify();
                return;
            };
            let anchor = window.mouse_position();
            let target_ms = shell
                .graph_view
                .canvas_frame
                .read()
                .and_then(|frame| wave_fraction(&frame, press.node, f32::from(anchor.x)))
                .map_or(0, |fraction| target_ms(fraction, duration_ms));
            shell.graph_gestures.media_seek = Some(Gesture {
                node: press.node,
                anchor,
                moved: false,
                target_ms,
                duration_ms,
                last_dispatch: None,
            });
            shell.sync_drag_demand();
            cx.notify();
        })
    })
}

/// A pointer move while the scrub is armed: retarget against the strip,
/// track the drag threshold, and pace the seeks. Consumes the move (no
/// rubber band, no card drag, no pan) like the other card gestures.
pub(in crate::ui::pages::graph) fn pointer_move(
    shell: &mut StudioShell,
    position: Point<Pixels>,
    cx: &mut Context<StudioShell>,
) -> bool {
    let Some(mut gesture) = shell.graph_gestures.media_seek else {
        return false;
    };
    // A missing frame or media layout keeps the previous target — the same
    // rule the reorder drag's drop boundary follows.
    gesture.target_ms = shell
        .graph_view
        .canvas_frame
        .read()
        .and_then(|frame| wave_fraction(&frame, gesture.node, f32::from(position.x)))
        .map_or(gesture.target_ms, |fraction| {
            target_ms(fraction, gesture.duration_ms)
        });
    let delta = position - gesture.anchor;
    let was_moved = gesture.moved;
    gesture.moved |= f32::from(delta.x).hypot(f32::from(delta.y)) >= DRAG_THRESHOLD;
    shell.graph_gestures.media_seek = Some(gesture);
    if gesture.moved != was_moved {
        // The frame demand arms at the flip: the drag preview redraws per
        // frame from the gesture, not per notify (the reorder drag's rule).
        shell.sync_drag_demand();
        cx.notify();
    }
    if gesture.moved {
        // The engine drops its ring per seek, so the throttle paces the
        // previews and the release sends the final position.
        let now = Instant::now();
        if due(now, gesture.last_dispatch) {
            if let Some(gesture) = shell.graph_gestures.media_seek.as_mut() {
                gesture.last_dispatch = Some(now);
            }
            dispatch_seek(shell, gesture.node, gesture.target_ms, cx);
            cx.notify();
        }
    }
    true
}

/// The left button came up (or was lost outside the window). `None` is a
/// plain cancel; `Some` dispatches exactly one seek for the final pointer
/// position — a press that never crossed the threshold seeks here too,
/// which is the click-to-seek dispatch.
pub(in crate::ui::pages::graph) fn release(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<Option<Point<Pixels>>>> {
    let this = this.clone();
    Rc::new(move |position, _, cx| {
        this.update(cx, |shell, cx| {
            let Some(mut gesture) = shell.graph_gestures.media_seek.take() else {
                return;
            };
            shell.sync_drag_demand();
            cx.notify();
            let Some(position) = position else {
                return;
            };
            // The final position settles against the release point: the
            // last move report can predate the release.
            if let Some(frame) = shell.graph_view.canvas_frame.read()
                && let Some(fraction) = wave_fraction(&frame, gesture.node, f32::from(position.x))
            {
                gesture.target_ms = target_ms(fraction, gesture.duration_ms);
            }
            dispatch_seek(shell, gesture.node, gesture.target_ms, cx);
        })
    })
}

/// The press's horizontal fraction across the card's waveform strip, from
/// the published frame; `None` when the frame or the card's media layout is
/// gone. Only the strip's horizontal span counts — the pointer may leave it
/// vertically without the scrub losing its place.
fn wave_fraction(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
    window_x: f32,
) -> Option<f32> {
    let (_, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))?;
    let media = layout.media.as_ref()?;
    let local_x = frame.local_position((window_x, 0.)).0;
    Some((local_x - media.wave.origin.x) / media.wave.size.width)
}

/// One `MediaAction::Seek` against the node's loaded track. The service
/// clamps it to the known length and no-ops when nothing is loaded, so a
/// gesture that outlived its track stays harmless.
fn dispatch_seek(
    shell: &mut StudioShell,
    node: moiren_core::graph::NodeId,
    position_ms: u32,
    cx: &mut Context<StudioShell>,
) {
    shell.state.update(cx, |state, _| {
        state.dispatch(AppRequest::MediaTransport {
            node,
            action: crate::service::MediaAction::Seek { position_ms },
        })
    });
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the glob chain would bind gpui_kit's `test`
    // module here, and a plain `#[test]` would then resolve through it to
    // the gpui runner macro instead of the built-in.
    use super::{due, target_ms};
    use std::time::{Duration, Instant};

    #[test]
    fn the_strip_fraction_maps_onto_the_track_and_clamps_both_ways() {
        assert_eq!(target_ms(0., 180_000), 0);
        assert_eq!(target_ms(1., 180_000), 180_000);
        assert_eq!(target_ms(0.5, 180_000), 90_000);
        assert_eq!(target_ms(0.25, 90_000), 22_500);
        assert_eq!(target_ms(-0.5, 180_000), 0);
        assert_eq!(target_ms(1.5, 180_000), 180_000);
    }

    #[test]
    fn a_zero_or_unknown_length_maps_every_fraction_to_zero() {
        assert_eq!(target_ms(0.5, 0), 0);
        assert_eq!(target_ms(1., 0), 0);
    }

    #[test]
    fn the_throttle_passes_the_first_seek_then_waits_out_the_interval() {
        let now = Instant::now();
        assert!(due(now, None), "the first seek is always due");
        assert!(!due(now, Some(now)), "a seek just sent is not due again");
        assert!(!due(now, Some(now - Duration::from_millis(399))));
        assert!(due(now, Some(now - Duration::from_millis(400))));
        assert!(due(now, Some(now - Duration::from_secs(1))));
    }
}
