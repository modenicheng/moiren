//! Developer-only probes and gesture drivers for the capture scenes.
use super::*;

/// Where a drag of the first mixer strip's fader starts: the thumb's center
/// on the registered track. `None` before the strips laid out.
pub(super) fn fader_press(shell: &StudioShell, cx: &App) -> Option<Point<Pixels>> {
    let node = shell.mixer.presentation.order.first()?;
    let slider = shell.mixer.presentation.faders.get(node)?.state.read(cx);
    let bounds = slider.bounds();
    (bounds.size.height > px(0.)).then(|| {
        // The fader's value space is inverted: 1 is the track top.
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * (1. - slider.value().end()),
        )
    })
}

/// The gesture `MOIREN_CAPTURE_DRAG` traces on the first strip's fader.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Sweep {
    /// A held pointer drag: the kit slider's drag-and-drop path.
    Drag,
    /// A precision-touchpad pan: pixel wheel deltas through the fader's
    /// gesture surface, which reach the screen as nested-model rebuilds.
    Pan,
}

/// The `MOIREN_CAPTURE_DRAG` gesture: sweeps the fader at `press` along a
/// ±40 px, one-second sine until `until` passes. A drag presses, moves the
/// pointer twice per frame and releases at the end; a pan scrolls once per
/// frame by the sweep's travel since the previous frame. The events take the
/// real input path, so the trace prices a live gesture frame by frame.
pub(super) fn sweep_fader(
    window: &mut Window,
    press: Point<Pixels>,
    sweep: Sweep,
    until: Instant,
    cx: &mut App,
) {
    if sweep == Sweep::Drag {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    }
    sweep_frame(window, press, sweep, Instant::now(), 0., until);
}

fn sweep_frame(
    window: &mut Window,
    press: Point<Pixels>,
    sweep: Sweep,
    started: Instant,
    last: f32,
    until: Instant,
) {
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        let offset = |elapsed: f32| 40. * (std::f32::consts::TAU * elapsed).sin();
        let at = |elapsed: f32| press + point(px(0.), px(offset(elapsed)));
        let elapsed = now.duration_since(started).as_secs_f32();
        let done = now >= until;
        match sweep {
            Sweep::Drag if done => window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: at(elapsed),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            ),
            Sweep::Drag => {
                // Two moves per frame: real pointers report faster than the
                // display refreshes, so a frame folds several Changes into
                // one rebuild.
                for elapsed in [(elapsed - 0.0035).max(0.), elapsed] {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: at(elapsed),
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                DispatchEventResult::default()
            }
            Sweep::Pan if done => return,
            Sweep::Pan => window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: press,
                    delta: ScrollDelta::Pixels(point(px(0.), px(offset(elapsed) - offset(last)))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            ),
        };
        if !done {
            sweep_frame(window, press, sweep, started, elapsed, until);
        }
    });
}

/// `MOIREN_CAPTURE_ECHO`: how long an edit takes to come back to the UI.
/// Dispatches a no-op strip edit 40 times, 60 ms apart, and times each from
/// the dispatch to the shell notification that delivers the snapshot which
/// consumed it: the service round trip plus however long the control pump
/// takes to pick the publish up. Nothing here drains the state itself, so
/// the number is the production pump's.
pub(super) async fn echo_probe(shell: &Entity<StudioShell>, cx: &mut AsyncApp) {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let in_flight: Rc<Cell<Option<(crate::service::RequestId, Instant)>>> = Rc::default();
    let samples: Rc<RefCell<Vec<f64>>> = Rc::default();
    let _delivery = cx.update(|cx| {
        let (in_flight, samples) = (in_flight.clone(), samples.clone());
        cx.observe(shell, move |shell, cx| {
            let Some((request, sent)) = in_flight.get() else {
                return;
            };
            if shell.read(cx).state.read(cx).snapshot.consumed_request_id >= request {
                samples
                    .borrow_mut()
                    .push(sent.elapsed().as_secs_f64() * 1000.);
                in_flight.set(None);
            }
        })
    });
    for _ in 0..40 {
        let request = shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                let node = state.snapshot.graph.nodes.first()?;
                let edit = crate::service::GraphEdit::SetMixer {
                    node: node.id,
                    state: node.mixer,
                };
                state.try_dispatch(AppRequest::EditGraph(edit)).ok()
            })
        });
        in_flight.set(request.map(|request| (request, Instant::now())));
        cx.background_executor()
            .timer(Duration::from_millis(60))
            .await;
    }
    in_flight.set(None);
    let mut samples = samples.take();
    samples.sort_by(f64::total_cmp);
    let at = |p: f64| samples[((samples.len() - 1) as f64 * p).round() as usize];
    if samples.is_empty() {
        eprintln!("Echo latency: no edit came back");
    } else {
        eprintln!(
            "Echo latency: p50={:.2}ms p95={:.2}ms max={:.2}ms (n={})",
            at(0.5),
            at(0.95),
            at(1.),
            samples.len()
        );
    }
}

/// Opens each status bar panel in turn and captures it at the comfortable
/// size. The panels open through the production path (`status_toggle`), so
/// a shot shows what a hover shows — the performance panel's sampler
/// included — without synthesizing a real pointer.
pub(super) async fn status_panels(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        capture,
        ..
    } = *session;
    use crate::ui::shell::status::StatusItem;
    // Whatever size the preceding captures left behind, review these at
    // the comfortable one.
    let _ = window.update(cx, |_, window, _| window.resize(size(px(1440.), px(900.))));
    cx.background_executor()
        .timer(Duration::from_millis(200))
        .await;
    for (name, item) in [
        ("status-engine", StatusItem::Engine),
        ("status-clock", StatusItem::Clock),
        ("status-xrun", StatusItem::Xrun),
        ("status-perf", StatusItem::Perf),
        ("status-format", StatusItem::Format),
    ] {
        // Toggle through the production path: the performance sampler starts with
        // the open, exactly as a hover would produce it.
        shell.update(cx, |shell, cx| shell.status_toggle(item, cx));
        // The panel fades in; the performance panel also needs two process
        // tables a second apart before its CPU shares are rates.
        let settle = if item == StatusItem::Perf { 1400 } else { 250 };
        cx.background_executor()
            .timer(Duration::from_millis(settle))
            .await;
        capture(cx, directory.join(format!("{name}.png")));
    }
    shell.update(cx, |shell, cx| shell.status_close(cx));
}
