//! The media card's managed tooltips. The card is a self-painted canvas, so
//! the element-side `.tooltip()` API has no element to hang on; this module
//! drives the graph page's own instance of the kit's managed-tooltip layer
//! ([`gpui_kit::base::TooltipOverlay`]) from the canvas's hit tracking
//! instead. The show delay, grace period, styling and viewport avoidance are
//! the overlay's, so an in-card hint behaves exactly like every other
//! tooltip in the window, renders above every card (deferred, never clipped
//! by one), and nothing here enters the cached canvas or its key.

use std::time::Duration;

use gpui_kit::base::{Placement, TooltipOverlay, TooltipRequest, TooltipTransition};
use gpui_kit::component::animation::{EffectTransition, ease_in_out_cubic, ease_out_cubic};
use gpui_kit::{
    AnyElement, AnyView, App, Bounds, Context, ElementId, FontWeight, Pixels, Window, div, px,
};

use super::super::*;
use crate::service::MediaPhase;
use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, CardMedia, HitTarget, KnobControl, MediaControl, MediaLayout, TextLayout,
};
use crate::ui::pages::graph::graph_canvas_view::warning_lead;

/// Duration of the slide-down enter animation, as gpui-component's tooltip
/// renders it.
const ENTER_DURATION: Duration = Duration::from_millis(150);
/// Duration of the position-slide animation when switching tooltips.
const SLIDE_DURATION: Duration = Duration::from_millis(200);

/// What the media card says about the control under the pointer.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::ui) struct MediaTooltip {
    pub text: String,
    /// The control's rect in window pixels: the bubble hangs off it.
    pub anchor: Bounds<Pixels>,
}

/// The graph page's own instance of the kit's managed-tooltip layer, with
/// the same enter/switch animation the window-level one (gpui-component's
/// `render_tooltip`) draws.
pub(in crate::ui) fn overlay() -> TooltipOverlay {
    TooltipOverlay::new().render_with(render_bubble)
}

/// The bubble's enter/switch presentation, verbatim the component's
/// `render_tooltip`: a 150 ms fade plus 4 px rise on entry, and a 200 ms
/// horizontal slide when the bubble moves within one row.
fn render_bubble(
    view: AnyView,
    transition: TooltipTransition,
    _: &mut Window,
    _: &mut App,
) -> AnyElement {
    let element = div().child(view);
    match transition {
        TooltipTransition::Switch {
            epoch,
            previous,
            current,
        } => {
            let same_row = (current.origin.y - previous.origin.y).abs() < px(10.);
            if !same_row {
                return element.into_any_element();
            }
            let dx = current.center().x - previous.center().x;
            EffectTransition::new(SLIDE_DURATION)
                .ease(ease_in_out_cubic)
                .slide_x(-dx, px(0.))
                .apply(
                    element,
                    ElementId::NamedInteger("tooltip-slide".into(), epoch as u64),
                )
                .into_any_element()
        }
        TooltipTransition::Enter { epoch } => EffectTransition::new(ENTER_DURATION)
            .ease(ease_out_cubic)
            .slide_y(px(4.), px(0.))
            .fade(0.0, 1.0)
            .apply(
                element,
                ElementId::NamedInteger("tooltip-enter".into(), epoch as u64),
            )
            .into_any_element(),
    }
}

/// Re-derives the tooltip from the pointer's hit against the published
/// frame: shows it, switches to a new one, or hides it. A no-op when
/// nothing changed. Call after every hover change (pointer move, release,
/// wheel scroll).
pub(in crate::ui::pages::graph) fn sync(
    shell: &mut StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let next = if shell.drag_active() {
        // Any gesture owns the pointer: no hints while it runs.
        None
    } else {
        let position = window.mouse_position();
        let pointer = (f32::from(position.x), f32::from(position.y));
        shell
            .graph_view
            .canvas_frame
            .read()
            .and_then(|frame| hovered_tooltip(&frame, shell, pointer, window, cx))
    };
    // The same text at the same anchor is a no-op: re-requesting would
    // replay the enter/switch animation on every pointer report.
    if shell.graph_view.media_tooltip == next {
        return;
    }
    shell.graph_view.media_tooltip.clone_from(&next);
    shell
        .graph_view
        .media_tooltip_overlay
        .update(cx, |overlay, cx| match next {
            Some(tooltip) => overlay.request_show(
                // The overlay re-runs this builder on every frame the bubble
                // is up, so the text rides a clone (an Arc bump), never a
                // move.
                TooltipRequest::new(tooltip.anchor, move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.text.clone())
                        .build(window, cx)
                })
                .with_placement(Placement::Bottom),
                window,
                cx,
            ),
            None => overlay.request_hide(window, cx),
        });
}

/// A press landed on the canvas: the bubble goes away at once (the managed
/// tooltips' own rule — the element-side triggers hide on mouse-down too).
pub(in crate::ui::pages::graph) fn press(window: &mut Window, cx: &mut App) {
    let Some(shell) = super::media_drop::shell_of(window, cx) else {
        return;
    };
    shell.update(cx, dismiss);
}

/// The pointer left the canvas altogether, for a panel or the window
/// chrome. Pointer reports stop at the canvas edge, so nothing out there
/// would ever derive the next — empty — tooltip: the canvas's hover-out
/// settles it instead, or the bubble would stay anchored to a control the
/// pointer left long ago. The canvas's hover dress leaves the same way.
pub(in crate::ui::pages::graph) fn leave(window: &mut Window, cx: &mut App) {
    let Some(shell) = super::media_drop::shell_of(window, cx) else {
        return;
    };
    shell.update(cx, |shell, cx| {
        super::super::interactions::pointer_left_canvas(shell, cx);
        dismiss(shell, cx);
    });
}

/// Clears the dedup record and collapses the bubble, or its armed show
/// delay, at once.
fn dismiss(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    shell.graph_view.media_tooltip = None;
    shell
        .graph_view
        .media_tooltip_overlay
        .update(cx, |overlay, cx| overlay.hide(cx));
}

/// The tooltip the pointer's hit calls for, `None` for every hit (or
/// non-hit) that says nothing.
fn hovered_tooltip(
    frame: &CanvasFrame,
    shell: &StudioShell,
    pointer: (f32, f32),
    window: &Window,
    cx: &App,
) -> Option<MediaTooltip> {
    match frame.hit_test(pointer) {
        Some(HitTarget::Media { node, control }) => {
            let id = frame.world.node_id(node)?;
            // The hit test walks paint order in reverse, so the topmost
            // card under the pointer owns it; resolve the same way.
            let index = frame
                .world
                .nodes
                .iter()
                .rposition(|probe| probe.node_id == Some(id))?;
            let media = frame.world.nodes[index].media.as_ref()?;
            let layout = frame.nodes[index].media.as_ref()?;
            // The published frame bakes the list scroll from the last
            // prepaint — one render behind the scroll store, and the wheel
            // path calls sync in that same event. A list-window hit is
            // therefore re-resolved against the live offset; the card and
            // its list window did not move.
            let control = if matches!(control, MediaControl::List) || control.row().is_some() {
                rehit_media_list(frame, shell, id, pointer, media, layout).unwrap_or(control)
            } else {
                control
            };
            // Copy the failure cause out of the snapshot here: it is a
            // `&'static str`, and the borrow must not reach the caller's
            // overlay update.
            let failure = if media.phase == MediaPhase::Failed {
                shell
                    .state
                    .read(cx)
                    .snapshot
                    .media
                    .iter()
                    .find(|entry| entry.node == id)
                    .and_then(|entry| entry.error)
            } else {
                None
            };
            let scroll = shell.graph_view.media_scroll.get(id);
            let row = control
                .row()
                .map(|index| layout.row(media.tracks.len(), index, scroll));
            // Whether a line is cut on the card: the painter's own overflow
            // test, read off the shared shaping cache — so the hint and the
            // ellipsis it stands in for cannot disagree, and a pointer
            // report adds no shaper run.
            let mut shapes = shell.graph_view.shapes.borrow_mut();
            let zoom = frame.camera.zoom;
            let mut cut = |text: &str, line: &TextLayout, weight, color| {
                shapes.label_overflows(window, zoom, text, line, weight, color)
            };
            let text = match control {
                // The truncated row's full title replaces (or joins) the
                // bare note the pure function answers with.
                MediaControl::Row { index } => {
                    let track = media.tracks.get(index)?;
                    let row = row.as_ref()?;
                    // A missing row's warning icon narrows the title
                    // column the painter truncates by.
                    let title = if track.missing {
                        warning_lead(row.bounds, row.title.clone(), layout.scale).1
                    } else {
                        row.title.clone()
                    };
                    let title_cut = cut(
                        &track.title,
                        &title,
                        FontWeight::NORMAL,
                        if track.missing {
                            theme::controls::DISABLED
                        } else {
                            theme::TEXT
                        },
                    );
                    match control_text(control, media, failure) {
                        Some(note) if title_cut => Some(format!("{} · {note}", track.title)),
                        Some(note) => Some(note),
                        None if title_cut => Some(track.title.clone()),
                        None => None,
                    }
                }
                MediaControl::NowPlaying => {
                    let track = media.current.and_then(|index| media.tracks.get(index))?;
                    let title_cut = cut(
                        &track.title,
                        &layout.title,
                        FontWeight::SEMIBOLD,
                        theme::TEXT,
                    );
                    let artist_cut = media.console.artist.as_deref().is_some_and(|artist| {
                        cut(
                            artist,
                            &layout.artist,
                            FontWeight::NORMAL,
                            theme::TEXT_MUTED,
                        )
                    });
                    console_text(media, title_cut, artist_cut)
                }
                other => control_text(other, media, failure),
            }?;
            let anchor = match control {
                MediaControl::Row { .. } => row.as_ref()?.title.bounds,
                MediaControl::Handle { .. } => row.as_ref()?.handle,
                MediaControl::Remove { .. } => row.as_ref()?.remove,
                MediaControl::Prev => layout.prev,
                MediaControl::PlayPause => layout.play,
                MediaControl::Next => layout.next,
                MediaControl::Mode => layout.mode,
                MediaControl::NowPlaying => layout.now_playing,
                MediaControl::Seek => layout.wave,
                MediaControl::PlaylistChip => layout.playlist_chip,
                MediaControl::ImportFiles => layout.import_files,
                MediaControl::ImportFolder => layout.import_folder,
                MediaControl::Clear => layout.clear,
                // The blank window rest is the wheel target, not a control.
                MediaControl::List => return None,
            };
            Some(MediaTooltip {
                text,
                anchor: frame.window_rect(anchor),
            })
        }
        // The strip fader a media card shares with the virtual input: its
        // "Volume" line names the reading the dial carries. The knob's own
        // projection is the single source of the text, so the tooltip and
        // the painted readout can never drift apart.
        Some(HitTarget::Knob {
            node,
            control: KnobControl::VirtualInputGain,
        }) => {
            let id = frame.world.node_id(node)?;
            let index = frame
                .world
                .nodes
                .iter()
                .rposition(|probe| probe.node_id == Some(id))?;
            let card = &frame.world.nodes[index];
            card.media.as_ref()?;
            let position = card
                .knobs
                .iter()
                .position(|knob| knob.control == KnobControl::VirtualInputGain)?;
            let dial = frame.nodes[index].knobs.get(position)?.dial;
            Some(MediaTooltip {
                text: format!(
                    "{}: {}",
                    t!("Volume"),
                    frame.fader_text(card, &card.knobs[position])
                ),
                anchor: frame.window_rect(dial),
            })
        }
        _ => None,
    }
}

/// The list-window control under `pointer`, re-derived against the LIVE
/// scroll offset: the same walk the frame's hit test runs, with the scroll
/// store's current value instead of the prepaint-baked one. `None` when
/// the pointer is not in the list window at all.
fn rehit_media_list(
    frame: &CanvasFrame,
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    pointer: (f32, f32),
    media: &CardMedia,
    layout: &MediaLayout,
) -> Option<MediaControl> {
    let local = frame.local_position(pointer);
    let cursor = point(local.0, local.1);
    if !layout.list.contains(&cursor) {
        return None;
    }
    let scroll = shell.graph_view.media_scroll.get(id);
    let tracks = media.tracks.len();
    for index in 0..tracks {
        let row = layout.row(tracks, index, scroll);
        // Rows keep their rects past the window (the paint clips), so the
        // walk skips the ones scrolled off the top and stops at the first
        // wholly below it — the frame's hit-test order, verbatim.
        if row.bounds.bottom() <= layout.list.origin.y {
            continue;
        }
        if row.bounds.origin.y >= layout.list.bottom() {
            break;
        }
        let control = if row.handle.contains(&cursor) {
            Some(MediaControl::Handle { index })
        } else if row.remove.contains(&cursor) {
            Some(MediaControl::Remove { index })
        } else if row.bounds.contains(&cursor) {
            Some(MediaControl::Row { index })
        } else {
            None
        };
        if let Some(control) = control {
            return Some(control);
        }
    }
    Some(MediaControl::List)
}

/// Pure function: the tooltip text for a hit — everything the control's own
/// state determines, minus the row-title truncation (measuring the glyph
/// widths needs the window, so `sync` composes that part). `None` means the
/// control says nothing.
pub(in crate::ui::pages::graph) fn control_text(
    control: MediaControl,
    media: &CardMedia,
    failure: Option<&'static str>,
) -> Option<String> {
    // A failed card's play slot names the failure; without a recorded cause
    // there is nothing to say.
    if media.phase == MediaPhase::Failed && control == MediaControl::PlayPause {
        return failure.map(|cause| t!(cause).into_owned());
    }
    match control {
        MediaControl::Prev => Some(t!("Previous").into_owned()),
        MediaControl::PlayPause => Some(if media.phase == MediaPhase::Playing {
            t!("Pause").into_owned()
        } else {
            t!("Play").into_owned()
        }),
        MediaControl::Next => Some(t!("Next").into_owned()),
        MediaControl::Mode => Some(crate::ui::presentation::media_mode_label(media.mode)),
        // The console's identity block speaks only when it is cut — the
        // row-body rule; `console_text` composes that, since it measures.
        // (The waveform's hover bubble — the position under the pointer —
        // is the seek slice's.)
        MediaControl::NowPlaying | MediaControl::Seek => None,
        MediaControl::PlaylistChip => Some(t!("Switch playlist").into_owned()),
        MediaControl::ImportFiles => Some(t!("Import audio files").into_owned()),
        MediaControl::ImportFolder => Some(t!("Import a folder of audio files").into_owned()),
        MediaControl::Clear => Some(t!("Clear list").into_owned()),
        MediaControl::Handle { .. } => Some(t!("Drag to reorder").into_owned()),
        MediaControl::Remove { .. } => Some(t!("Remove from playlist").into_owned()),
        // The row body speaks only when it must: the missing-file note. A
        // truncated title is composed onto it by `sync`, which measures.
        MediaControl::Row { index } => media
            .tracks
            .get(index)
            .filter(|track| track.missing)
            .map(|_| t!("The file is missing").into_owned()),
        // The blank window rest is the wheel target, not a control.
        MediaControl::List => None,
    }
}

/// Pure function: the console block's bubble for a highlighted track — the
/// full title, joined with the artist when the analysis found one — only
/// when the card cut one of the two lines. A block that spells both out
/// says nothing, the same rule as a track row.
fn console_text(media: &CardMedia, title_cut: bool, artist_cut: bool) -> Option<String> {
    if !title_cut && !artist_cut {
        return None;
    }
    let track = media.current.and_then(|index| media.tracks.get(index))?;
    Some(match media.console.artist.as_deref() {
        Some(artist) => format!("{}\n{artist}", track.title),
        None => track.title.clone(),
    })
}

// Not `use super::*`: the glob chain would bind gpui_kit's `test` module
// here, and a plain `#[test]` would then resolve through it to the gpui
// runner macro instead of the built-in (the same reason media_live's and
// page's test modules import only the items under test).
#[cfg(test)]
mod tests {
    use crate::service::{MediaPhase, PlayMode};
    use crate::ui::pages::graph::graph_canvas::{CardMedia, CardTrack, MediaControl};
    use crate::ui::presentation::media_mode_label;
    use moiren_i18n::t;

    use super::{console_text, control_text};

    fn media(phase: MediaPhase, tracks: Vec<CardTrack>) -> CardMedia {
        CardMedia {
            phase,
            mode: PlayMode::Sequential,
            playlist_name: String::new(),
            tracks,
            current: None,
            importing: false,
            console: Default::default(),
        }
    }

    fn track(missing: bool) -> CardTrack {
        CardTrack {
            title: "Track".into(),
            duration: "3:00".into(),
            missing,
        }
    }

    #[test]
    fn the_transport_buttons_name_their_action_and_a_playing_one_says_pause() {
        let idle = media(MediaPhase::Stopped, vec![]);
        assert_eq!(
            control_text(MediaControl::Prev, &idle, None),
            Some(t!("Previous").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::PlayPause, &idle, None),
            Some(t!("Play").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::Next, &idle, None),
            Some(t!("Next").into_owned())
        );
        let sounding = media(MediaPhase::Playing, vec![]);
        assert_eq!(
            control_text(MediaControl::PlayPause, &sounding, None),
            Some(t!("Pause").into_owned())
        );
    }

    #[test]
    fn a_failed_play_slot_names_the_recorded_cause_and_nothing_else_does() {
        let failed = media(MediaPhase::Failed, vec![]);
        assert_eq!(
            control_text(
                MediaControl::PlayPause,
                &failed,
                Some("Start audio before playback")
            ),
            Some(t!("Start audio before playback").into_owned())
        );
        // Without a recorded cause there is nothing to say.
        assert_eq!(control_text(MediaControl::PlayPause, &failed, None), None);
        // Other controls keep their own labels on a failed card.
        assert_eq!(
            control_text(
                MediaControl::Prev,
                &failed,
                Some("Start audio before playback")
            ),
            Some(t!("Previous").into_owned())
        );
    }

    #[test]
    fn the_mode_chip_imports_and_clear_controls_name_their_action() {
        let idle = media(MediaPhase::Stopped, vec![]);
        assert_eq!(
            control_text(MediaControl::Mode, &idle, None),
            Some(media_mode_label(idle.mode))
        );
        assert_eq!(
            control_text(MediaControl::PlaylistChip, &idle, None),
            Some(t!("Switch playlist").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::ImportFiles, &idle, None),
            Some(t!("Import audio files").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::ImportFolder, &idle, None),
            Some(t!("Import a folder of audio files").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::Clear, &idle, None),
            Some(t!("Clear list").into_owned())
        );
    }

    #[test]
    fn a_row_handle_and_remove_name_their_gestures() {
        let idle = media(MediaPhase::Stopped, vec![track(false)]);
        assert_eq!(
            control_text(MediaControl::Handle { index: 0 }, &idle, None),
            Some(t!("Drag to reorder").into_owned())
        );
        assert_eq!(
            control_text(MediaControl::Remove { index: 0 }, &idle, None),
            Some(t!("Remove from playlist").into_owned())
        );
    }

    #[test]
    fn a_row_body_speaks_only_for_a_missing_file() {
        let present = media(MediaPhase::Stopped, vec![track(false)]);
        assert_eq!(
            control_text(MediaControl::Row { index: 0 }, &present, None),
            None
        );
        let absent = media(MediaPhase::Stopped, vec![track(true)]);
        assert_eq!(
            control_text(MediaControl::Row { index: 0 }, &absent, None),
            Some(t!("The file is missing").into_owned())
        );
        // A row past the list has nothing to speak about.
        assert_eq!(
            control_text(MediaControl::Row { index: 7 }, &absent, None),
            None
        );
    }

    #[test]
    fn the_list_window_rest_says_nothing() {
        let idle = media(MediaPhase::Stopped, vec![track(false); 7]);
        assert_eq!(control_text(MediaControl::List, &idle, None), None);
    }

    /// The console's identity block bubbles the full title — joined with
    /// the artist when the analysis found one — only for a line the card
    /// cut short; spelled out in full it says nothing, and so does a card
    /// without a highlighted track. The waveform's hover bubble (the
    /// position under the pointer) belongs to the seek slice, so the strip
    /// itself stays silent.
    #[test]
    fn the_console_block_speaks_only_for_a_cut_line() {
        use crate::ui::pages::graph::graph_canvas::CardConsole;

        let mut playing = media(MediaPhase::Playing, vec![track(false)]);
        playing.current = Some(0);
        assert_eq!(console_text(&playing, false, false), None);
        assert_eq!(
            console_text(&playing, true, false),
            Some("Track".to_string())
        );
        playing.console = CardConsole {
            artist: Some("Anonym".into()),
            ..CardConsole::default()
        };
        assert_eq!(
            console_text(&playing, true, false),
            Some("Track\nAnonym".to_string())
        );
        assert_eq!(
            console_text(&playing, false, true),
            Some("Track\nAnonym".to_string()),
            "a cut artist line alone bubbles the block"
        );
        assert_eq!(console_text(&playing, false, false), None);
        // Without a highlighted track there is nothing to name, cut or not.
        let idle = media(MediaPhase::Stopped, vec![track(false)]);
        assert_eq!(console_text(&idle, true, true), None);
        // The per-control text leaves the measuring to `sync`.
        assert_eq!(control_text(MediaControl::NowPlaying, &playing, None), None);
        assert_eq!(control_text(MediaControl::Seek, &playing, None), None);
    }
}
