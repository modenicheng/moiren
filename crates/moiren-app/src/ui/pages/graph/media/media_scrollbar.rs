//! The media playlist cards' overlay scrollbars: one vertical strip per
//! overflowing list window, mounted as a sibling layer above the cached
//! canvas — the application rows' scrollbar layer with media geometry.

use gpui_kit::base::ScrollbarAxis;
use gpui_kit::{Bounds, Entity, Pixels, Point, Size, point, px, size};

use crate::ui::shell::StudioShell;

/// GPUI's shared scrollbar measures in window pixels, while the media list
/// uses an unscaled scroll offset so zooming never changes which rows show.
#[derive(Clone)]
struct MediaScrollbar {
    node: moiren_core::graph::NodeId,
    scroll: super::media_card::MediaScroll,
    viewport: Bounds<Pixels>,
    /// The list's remaining scroll range, unscaled like the offset.
    limit: f32,
    scale: f32,
}

impl gpui_kit::base::ScrollbarHandle for MediaScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.viewport
    }

    fn offset(&self) -> Point<Pixels> {
        point(
            px(0.),
            -px(self.scroll.get(self.node).min(self.limit) * self.scale),
        )
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let offset = (-f32::from(offset.y) / self.scale).clamp(0., self.limit);
        self.scroll.set(self.node, offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        self.viewport.size + size(px(0.), px(self.limit * self.scale))
    }
}

/// Media track windows' overlay scrollbars: a mounted sibling layer above
/// the cached canvas, like the application rows' one.
pub(in crate::ui::pages::graph) fn scrollbars(
    shell: &StudioShell,
    this: &Entity<StudioShell>,
) -> impl gpui_kit::IntoElement {
    use super::super::graph_canvas_view::PreparedFrame;
    use crate::ui::observe::TestObserve;
    use crate::ui::widgets::overlay_scrollbar::{styled_scrollbar, vertical_scrollbar_track};
    use gpui_kit::InteractiveElement;
    use gpui_kit::ParentElement;
    use gpui_kit::{AvailableSpace, IntoElement, MouseButton, SharedString, Styled, canvas, div};

    let frame: PreparedFrame = shell.graph_view.canvas_frame.clone();
    let offsets = shell.graph_view.media_scroll.clone();
    let overlays = shell.graph_view.overlays.clone();
    let enabled = !shell.graph_gestures.hand_tool && !shell.drag_active();
    let background_down = super::super::interactions::background_down(this);
    let focus = shell.graph_view.focus.clone();
    canvas(
        move |_, window, cx| {
            let mut bars = Vec::new();
            if !enabled || cx.has_active_drag() {
                return bars;
            }
            let Some(frame) = frame.read() else {
                return bars;
            };
            let hud = overlays.rects();
            for (index, (node, layout)) in frame.world.nodes.iter().zip(&frame.nodes).enumerate() {
                let Some(id) = node.node_id else {
                    continue;
                };
                let Some(card) = node.media.as_ref() else {
                    continue;
                };
                let Some(media) = layout.media.as_ref() else {
                    continue;
                };
                let limit = crate::ui::pages::graph::graph_canvas::MediaLayout::scroll_limit(
                    card.tracks.len(),
                );
                if limit <= 0. {
                    continue;
                }
                let viewport = frame.window_rect(media.list);
                let track = vertical_scrollbar_track(viewport, media.scale);
                // Kit 0.7.3 uses the full track coordinates in its listeners,
                // even when a content mask clips the paint. Don't mount a
                // partial track where it could intercept a covering control.
                if track.intersect(&frame.bounds) != track
                    || hud.iter().any(|bounds| bounds.intersects(&track))
                    || frame.nodes[index + 1..]
                        .iter()
                        .any(|later| frame.window_rect(later.card).intersects(&track))
                {
                    continue;
                }
                let handle = MediaScrollbar {
                    node: id,
                    scroll: offsets.clone(),
                    viewport: track,
                    limit,
                    scale: media.scale,
                };
                let bar_id = SharedString::from(format!("scrollbar-media-list-{}", node.id));
                let background_down = background_down.clone();
                let focus = focus.clone();
                let bounds = frame.bounds;
                let mut element = div()
                    .id(bar_id)
                    .relative()
                    .w(track.size.width)
                    .h(track.size.height)
                    .child(styled_scrollbar(
                        &handle,
                        ScrollbarAxis::Vertical,
                        media.scale,
                    ))
                    // Kit handles every mouse button there. Give right and
                    // middle back to the canvas's existing pan/context path.
                    .child(div().absolute().inset_0().on_any_mouse_down(
                        move |event, window, cx| {
                            if matches!(event.button, MouseButton::Right | MouseButton::Middle) {
                                window.focus(&focus, cx);
                                background_down((event.clone(), bounds), window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .gpui_test_observe()
                    .into_any_element();
                element.prepaint_as_root(
                    track.origin,
                    size(
                        AvailableSpace::Definite(track.size.width),
                        AvailableSpace::Definite(track.size.height),
                    ),
                    window,
                    cx,
                );
                bars.push(element);
            }
            bars
        },
        |_, bars, window, cx| {
            for mut bar in bars {
                bar.paint(window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}
