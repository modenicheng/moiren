//! Tray flyout window: quick fader access to the audio-relevant mixer
//! strips (sources, buses, sinks) without opening the main window.
//!
//! Faders reuse the main mixer's rows verbatim, so both share the identical
//! perceptual value space and edit path (see `crate::ui::editors`): drag
//! Changes dispatch coalesced, the release's final value always lands, and
//! the wheel and double-click gestures edit immediately, as do mute/solo
//! clicks.
//!
//! The strips are a cached panel ([`TrayPanel`]) and the live meter bars a
//! hot surface ([`FlyoutMeters`]) over them — the same two-tier split as the
//! main window's pages (design 17). Meter observations pump the
//! application's one `NodeMeters` table (shared with the main window
//! through `UiState`), so both windows see identical ballistics. Escape
//! closes the window.

use moiren_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::controls::{button, heading, label};
use super::desktop::Desktop;
use super::hot::{HotLayerView, HotSurface, MeterTracks};
use super::mixer::{node_kind_color, strip_subtitle};
use super::panel::{CachedPanel, PanelHost, PublishRef};
use super::*;
use crate::service::{AppSnapshot, GraphNodeState, GraphSnapshot};
use crate::ui::editors::{
    SliderSlot, fader_readout_gain, fader_rows, mixer_edit, reset_clip_on_click, sync_faders,
};
use crate::ui::monitoring::DisplayLevel;
use crate::ui::presentation::{db_text, display_label, io_binding_name};
use crate::ui::shared_frame::SharedFrame;
use crate::ui::widgets::fader::{FaderScale, fader};
use crate::ui::widgets::layout::ButtonGroupFrame;
use crate::ui::widgets::meters::{VERTICAL_CLIP_REACH, paint_clip_lamp, paint_meter_fill};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, overlay_scrollbar};
use crate::ui::widgets::smooth_scroll::SmoothScroll;
use gpui_kit::base::ScrollbarAxis;
use moiren_core::graph::{NodeId, NodeKind};

const STRIP_WIDTH: f32 = 104.;
const BINDING_LINE_HEIGHT: f32 = 14.;
const FLYOUT_HEIGHT: f32 = 372. + BINDING_LINE_HEIGHT + theme::SPACE_0_5;
const MIN_WIDTH: f32 = 280.;
const TRACK_HEIGHT: f32 = 196.;
const METER_BAR_WIDTH: f32 = 7.;
const METER_BAR_GAP: f32 = 2.;
const METER_WIDTH: f32 = METER_BAR_WIDTH * 2. + METER_BAR_GAP;
const UNITY_LABEL_WIDTH: f32 = 12.;
const UNITY_LABEL_HEIGHT: f32 = 12.;

#[cfg(windows)]
mod resize;

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

/// Strips shown in the flyout: nodes that carry audio in and out of the
/// graph — the input and media-playlist sources, buses and sinks. DSP
/// shaping stays in the main mixer.
pub(super) fn strip_ids(snapshot: &GraphSnapshot) -> Vec<NodeId> {
    snapshot
        .nodes
        .iter()
        .filter(|node| {
            snapshot.graph.get_node(node.id).is_ok_and(|node| {
                matches!(
                    node.kind(),
                    NodeKind::Source | NodeKind::MediaPlaylist | NodeKind::Bus | NodeKind::Sink
                )
            })
        })
        .map(|node| node.id)
        .collect()
}

/// Window size for a flyout showing `strips` entries.
pub(super) fn preferred_size(strips: usize, width: Option<Pixels>) -> Size<Pixels> {
    size(
        width.unwrap_or_else(|| px((strips as f32 * STRIP_WIDTH + 24.).clamp(MIN_WIDTH, 560.))),
        px(FLYOUT_HEIGHT),
    )
}

pub(crate) struct TrayMixer {
    state: Entity<UiState>,
    desktop: Option<WeakEntity<Desktop>>,
    faders: BTreeMap<NodeId, SliderSlot>,
    focus: FocusHandle,
    viewport: Size<Pixels>,
    #[cfg(windows)]
    resize_drag: std::rc::Rc<std::cell::Cell<Option<resize::Drag>>>,
    /// Where each strip's meter track sits, registered by the strips'
    /// canvases during a rebuild and read by the hot layer at paint time.
    geometry: SharedFrame<MeterTracks>,
    panel: Entity<TrayPanelHost>,
    meter_layer: Entity<FlyoutMeterLayer>,
    /// The strip row's scroll: the cached panel's paint bakes coordinates,
    /// so the offset rides `TrayKey`.
    strips_scroll: ScrollHandle,
}

impl TrayMixer {
    pub(super) fn new(
        state: Entity<UiState>,
        desktop: Option<WeakEntity<Desktop>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::install(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.on_release(|this, cx| this.release_desktop(cx)).detach();
        let this = cx.entity();
        let panel = cx.new(|cx| TrayPanelHost::new(TrayPanel, this.clone(), cx));
        // One geometry frame shared by both halves of the pipeline: the
        // strips' canvases publish into it and the hot surface reads it. Two
        // separate frames would leave the flyout without any meter bars.
        let geometry = SharedFrame::default();
        let meters = std::rc::Rc::new(std::cell::RefCell::new(FlyoutMeters::new(
            this.downgrade(),
            geometry.clone(),
        )));
        let meter_layer = cx.new(|_| FlyoutMeterLayer::new(meters));
        cx.observe_window_bounds(window, |flyout, window, cx| {
            let viewport = window.viewport_size();
            if flyout.viewport != viewport {
                if flyout.viewport.width != viewport.width
                    && let Some(desktop) = &flyout.desktop
                {
                    let _ = desktop.update(cx, |desktop, _| {
                        desktop.flyout_width = Some(viewport.width);
                    });
                }
                flyout.viewport = viewport;
                cx.notify();
            }
        })
        .detach();
        Self {
            state,
            desktop,
            faders: BTreeMap::new(),
            focus,
            viewport: window.viewport_size(),
            #[cfg(windows)]
            resize_drag: Default::default(),
            geometry,
            panel,
            meter_layer,
            strips_scroll: ScrollHandle::new(),
        }
    }

    /// Drop the desktop's flyout handles so a stale window never blocks the
    /// next toggle.
    fn release_desktop(&self, cx: &mut App) {
        if let Some(desktop) = self.desktop.clone() {
            let _ = desktop.update(cx, |desktop, _| {
                desktop.flyout = None;
                desktop.flyout_view = None;
            });
        }
    }

    /// Advance the shared meter observations once; every rendered strip
    /// counts as visible because the flyout shows no other content. The
    /// desktop poll calls this while the flyout is at rest; the hot layer
    /// calls it per frame while motion lasts.
    pub(super) fn pump_meters(&mut self, cx: &mut Context<Self>) -> bool {
        self.state.update(cx, |state, _| {
            // Iterate the fader rows straight through: collecting the visible
            // set here would allocate on every pump tick (HC-14).
            state
                .node_meters
                .update(&state.snapshot, self.faders.keys().copied())
        })
    }

    /// The flyout's shared UI state, for tests that assert on the meter table
    /// the flyout's own window pumps.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn state(&self) -> &Entity<UiState> {
        &self.state
    }

    fn sync_faders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self.state.read(cx).snapshot.graph.clone();
        self.faders.retain(|id, _| graph.node(*id).is_some());
        // The shared rows cover every node; the flyout keeps only the
        // audio-bearing strips (sources, buses, sinks).
        let strips: BTreeSet<NodeId> = strip_ids(&graph).into_iter().collect();
        let mut rows = fader_rows(&graph);
        rows.retain(|(id, _, _)| strips.contains(id));
        sync_faders(window, cx, &self.state, &mut self.faders, rows);
    }
}

impl Render for TrayMixer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = strip_ids(&self.state.read(cx).snapshot.graph).is_empty();
        // Keep the overlay scrollbar as a live sibling outside `.cached(...)`
        // so its hover/drag hitboxes register freshly every frame.
        let body = div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(SmoothScroll::new(
                "smooth-scroll-tray-mixer-strips",
                &self.strips_scroll,
                self.panel
                    .clone()
                    .cached(StyleRefinement::default().size_full())
                    .into_any_element(),
            ))
            .when(!empty, |el| {
                el.child(overlay_scrollbar(
                    &self.strips_scroll,
                    "scrollbar-tray-mixer-strips",
                    ScrollbarAxis::Horizontal,
                ))
            });
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_LG))
            .border_1()
            .border_color(theme::border::STRONG)
            .bg(theme::surface::PANEL)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .px(px(theme::SPACE_3))
                    .h(px(theme::size::PANEL_HEADER_HEIGHT))
                    .border_b_1()
                    .border_color(theme::border::DEFAULT)
                    .child(heading(t!("Mixer")))
                    .child(div().flex_1())
                    .child(open_button(cx)),
            )
            .child(body);
        let root = div()
            .id("tray-mixer")
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window: &mut Window, _: &mut App| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .size_full()
            .relative()
            .child(frame)
            .child(self.meter_layer.clone());
        #[cfg(windows)]
        let root = root
            .child(resize::edge(resize::Side::Left, &self.resize_drag))
            .child(resize::edge(resize::Side::Right, &self.resize_drag))
            .child(resize::capture(&self.resize_drag));
        root
    }
}

#[derive(PartialEq)]
struct TrayKey {
    snapshot: PublishRef<AppSnapshot>,
    viewport: Size<Pixels>,
    /// The strip row scrolls inside the cached panel (same
    /// scroll-under-cache rationale as the main window's pages).
    strips_scroll: Point<Pixels>,
}

/// The flyout's strip panel: faders, mute/solo, and readouts, rebuilt only
/// when the published snapshot changes.
struct TrayPanel;

type TrayPanelHost = PanelHost<TrayPanel>;

impl CachedPanel for TrayPanel {
    type Owner = TrayMixer;
    type Key = TrayKey;

    fn key(&self, owner: &Self::Owner, cx: &App) -> Self::Key {
        Self::Key {
            snapshot: PublishRef::new(Arc::clone(&owner.state.read(cx).snapshot)),
            viewport: owner.viewport,
            strips_scroll: owner.strips_scroll.offset(),
        }
    }

    fn render(
        &self,
        owner: &mut Self::Owner,
        window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        owner.sync_faders(window, cx);
        let snapshot = &owner.state.read(cx).snapshot;
        let graph = &snapshot.graph;
        let ids = strip_ids(graph);
        let empty = ids.is_empty();

        let mut strips = div()
            .id("tray-mixer-strips")
            .w_full()
            .h_full()
            .flex()
            .track_scroll(&owner.strips_scroll)
            .restrict_scroll_to_axis()
            .overflow_x_scroll()
            .on_scroll_wheel(notify_owner(cx.entity()));
        for (index, id) in ids.into_iter().enumerate() {
            let (Ok(node), Some(entry)) = (graph.graph.get_node(id), graph.node(id)) else {
                continue;
            };
            strips = strips.child(strip(
                owner,
                entry,
                binding_subtitle(snapshot, entry, node.kind()),
                strip_subtitle(index + 1, node.kind(), node.strip_channels()),
                node.kind(),
                cx,
            ));
        }

        if empty {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(theme::SPACE_4))
                .child(label(t!("No strips · open Moiren to build a graph")))
                .into_any_element()
        } else {
            strips.gpui_test_observe().into_any_element()
        }
    }

    fn on_rebuild(&self, owner: &mut Self::Owner) {
        // Geometry is registered by the strip canvases during this same
        // layout pass; stale placements must not survive a rebuild.
        owner.geometry.reset();
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        // SliderState is a model entity, not a Render view in the dispatch
        // tree; its notifications cannot invalidate this cached ancestor by
        // themselves.
        let sliders = owner.read_with(cx, |owner, _| {
            owner
                .faders
                .values()
                .map(|slot| slot.state.clone())
                .collect::<Vec<_>>()
        });
        sliders
            .into_iter()
            .map(|slider| cx.observe(&slider, |host, _, cx| host.notify_nested(cx)))
            .collect()
    }
}

fn open_button(cx: &Context<TrayMixer>) -> impl IntoElement {
    let this = cx.entity();
    button("tray-mixer-open", t!("Open"))
        .variant(ButtonVariant::Ghost)
        .on_click(move |_, _, cx| {
            this.update(cx, |flyout, cx| {
                if let Some(desktop) = flyout.desktop.clone() {
                    let _ = desktop.update(cx, |desktop, cx| {
                        if let Err(error) = desktop.show_window(cx) {
                            log::warn!(target: "moiren::ui", "Moiren show window: {error}");
                        }
                    });
                }
                cx.notify();
            });
        })
}

fn binding_subtitle(snapshot: &AppSnapshot, entry: &GraphNodeState, kind: NodeKind) -> String {
    match kind {
        NodeKind::Source | NodeKind::Sink => {
            io_binding_name(snapshot, entry, kind).unwrap_or_else(|| t!("Not bound").into_owned())
        }
        _ => String::new(),
    }
}

fn strip(
    flyout: &TrayMixer,
    entry: &GraphNodeState,
    binding: String,
    subtitle: String,
    kind: NodeKind,
    cx: &Context<TrayMixer>,
) -> impl IntoElement {
    let id = entry.id;
    let color = node_kind_color(kind);
    div()
        .id(SharedString::from(format!("tray-strip-{id:?}")))
        .flex()
        .flex_col()
        .flex_none()
        .w(px(STRIP_WIDTH))
        .min_h_0()
        .bg(theme::surface::PANEL)
        .border_r_1()
        .border_color(theme::border::DEFAULT)
        .child(div().h(px(3.)).flex_none().bg(theme::dim(color)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_0_5))
                .flex_none()
                .min_w_0()
                .px(px(theme::SPACE_2))
                .py(px(theme::SPACE_2))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_role(theme::TextRole::LabelStrong)
                        .text_color(theme::fg::PRIMARY)
                        .child(display_label(entry)),
                )
                .child(binding_line(id, binding))
                .child(label(subtitle).min_w_0().truncate()),
        )
        .child(
            div()
                .id(SharedString::from(format!("tray-strip-levels-{id:?}")))
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .h(px(TRACK_HEIGHT))
                .mt(px(VERTICAL_CLIP_REACH))
                .mb(px(theme::SPACE_1_5))
                .child(fader(
                    &flyout.faders[&id].state,
                    &flyout.faders[&id].behavior,
                    cx,
                ))
                .child(unity_mark(id))
                .child(meter_track(flyout, id, cx))
                .gpui_test_observe(),
        )
        .child(
            div()
                .id(SharedString::from(format!("tray-strip-controls-{id:?}")))
                .flex_none()
                .w_full()
                .px(px(theme::SPACE_2))
                .pb(px(theme::SPACE_1_5))
                .child(
                    ButtonGroupFrame::new().child(
                        div()
                            .flex()
                            .w_full()
                            .h(px(ControlSize::Small.metrics().height))
                            .child(
                                div().flex_1().min_w_0().child(
                                    button(
                                        SharedString::from(format!("tray-strip-mute-{id:?}")),
                                        t!("M"),
                                    )
                                    .group_cell()
                                    .tooltip(t!("Mute this channel"))
                                    .choice(entry.mixer.muted)
                                    .on_click(mixer_edit(
                                        flyout.state.clone(),
                                        cx.entity(),
                                        id,
                                        |state| state.muted = !state.muted,
                                    )),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .border_l_1()
                                    .border_color(theme::border::DEFAULT)
                                    .child(
                                        button(
                                            SharedString::from(format!("tray-strip-solo-{id:?}")),
                                            t!("S"),
                                        )
                                        .group_cell()
                                        .tooltip(t!(
                                            "Solo this channel and its connected signal path"
                                        ))
                                        .choice(entry.mixer.solo)
                                        .on_click(
                                            mixer_edit(
                                                flyout.state.clone(),
                                                cx.entity(),
                                                id,
                                                |state| state.solo = !state.solo,
                                            ),
                                        ),
                                    ),
                            ),
                    ),
                )
                .gpui_test_observe(),
        )
        .child(
            div()
                .id(SharedString::from(format!("tray-strip-readout-{id:?}")))
                .flex()
                .flex_none()
                .justify_center()
                // 10 px: the gain readout's breathing room above the
                // flyout's bottom edge, off the spacing grid.
                .pb(px(10.))
                .child(
                    div()
                        .text_role(theme::TextRole::MetricSm)
                        .text_color(theme::fg::SECONDARY)
                        .child(db_text(fader_readout_gain(
                            flyout.faders.get(&id),
                            entry.mixer.gain,
                            cx,
                        ))),
                )
                .gpui_test_observe(),
        )
        .gpui_test_observe()
}

fn binding_line(id: NodeId, binding: String) -> impl IntoElement {
    let has_label = !binding.is_empty();
    let full_name = binding.clone();
    div()
        .id(SharedString::from(format!("tray-strip-binding-{id:?}")))
        .min_w_0()
        .h(px(BINDING_LINE_HEIGHT))
        .text_role(theme::TextRole::LabelSm)
        .line_height(px(BINDING_LINE_HEIGHT))
        .text_color(theme::fg::SECONDARY)
        .truncate()
        .child(binding)
        .when(has_label, |line| {
            line.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(full_name.clone()).build(window, cx)
            })
        })
        .gpui_test_observe()
}

/// The shared 0 dB (gain) / 0 dBFS (meter) reference. No other scale ticks
/// are needed here; the short rule ends at the meter's edge.
fn unity_mark(id: NodeId) -> impl IntoElement {
    div()
        .relative()
        .h_full()
        .w(px(UNITY_LABEL_WIDTH + theme::SPACE_1))
        .flex_none()
        .child(
            div()
                .id(SharedString::from(format!("tray-strip-unity-{id:?}")))
                .absolute()
                .top(relative(FaderScale::position(1.)))
                .right_0()
                .w(px(theme::SPACE_1))
                .h(px(theme::HAIRLINE_W))
                .bg(theme::fg::MUTED)
                .gpui_test_observe(),
        )
        .child(
            div()
                .absolute()
                .top(relative(FaderScale::position(1.)))
                .mt(px(-UNITY_LABEL_HEIGHT / 2.))
                .w(px(UNITY_LABEL_WIDTH))
                .text_role(theme::TextRole::MetricSm)
                .line_height(px(UNITY_LABEL_HEIGHT))
                .text_center()
                .text_color(theme::fg::MUTED)
                .child(t!("0").into_owned()),
        )
}

/// The strip's meter footprint: a painting-free canvas that registers the
/// track's bounds for the hot layer, sized like the DOM meter it replaced.
/// The clip reset rides this element alone — not the fader's — so the
/// flyout clicks meters exactly like the main mixer and the inspector do,
/// and a press on the fader never resets a clip.
fn meter_track(flyout: &TrayMixer, id: NodeId, cx: &Context<TrayMixer>) -> impl IntoElement {
    let geometry = flyout.geometry.clone();
    div()
        .id(SharedString::from(format!("tray-meter-{id:?}")))
        .relative()
        .w(px(METER_WIDTH))
        .h_full()
        .flex_none()
        .child(
            div()
                .id(SharedString::from(format!("tray-meter-hit-{id:?}")))
                .absolute()
                .top(px(-VERTICAL_CLIP_REACH))
                .bottom_0()
                .w_full()
                .on_mouse_down(
                    MouseButton::Left,
                    reset_clip_on_click(flyout.state.clone(), cx.entity(), id),
                ),
        )
        .child(
            canvas(
                move |bounds, window, _| {
                    geometry
                        .update(|geometry| geometry.register(id, bounds, window.content_mask()));
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
        .gpui_test_observe()
}

/// The flyout's hot surface: live bars over the cached strips, painting from
/// the geometry the strips registered and the shared observations.
struct FlyoutMeters {
    flyout: WeakEntity<TrayMixer>,
    geometry: SharedFrame<MeterTracks>,
    /// How many registered tracks this surface has painted. Test-visible
    /// census: a frame with registered tracks but zero paints means the
    /// layer is not drawing (the regression that muted the flyout).
    painted_tracks: std::cell::Cell<usize>,
}

impl FlyoutMeters {
    pub(crate) fn new(flyout: WeakEntity<TrayMixer>, geometry: SharedFrame<MeterTracks>) -> Self {
        Self {
            flyout,
            geometry,
            painted_tracks: std::cell::Cell::new(0),
        }
    }

    /// Tracks the sibling panel registered for this surface. Empty means the
    /// two halves of the pipeline drifted apart and the flyout has no meters.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn registered_tracks(&self) -> usize {
        self.geometry.read().map_or(0, |frame| frame.iter().count())
    }

    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn painted_tracks(&self) -> usize {
        self.painted_tracks.get()
    }
}

type FlyoutMeterLayer = HotLayerView<FlyoutMeters>;

impl HotSurface for FlyoutMeters {
    type Frame = MeterTracks;

    fn pump(&mut self, _window: &mut Window, cx: &mut App) -> bool {
        let Some(flyout) = self.flyout.upgrade() else {
            return false;
        };
        flyout.update(cx, |flyout, cx| {
            flyout.pump_meters(cx);
            let state = flyout.state.read(cx);
            state.snapshot.phase == SessionPhase::Running && !state.node_meters.at_rest()
        })
    }

    fn frame(&self) -> &SharedFrame<MeterTracks> {
        &self.geometry
    }

    fn paint(
        &self,
        frame: &MeterTracks,
        _layer: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(flyout) = self.flyout.upgrade() else {
            return;
        };
        flyout.update(cx, |flyout, cx| {
            for (id, bounds, mask) in frame.iter() {
                let (channels, levels, clips) = {
                    let state = flyout.state.read(cx);
                    let channels = state
                        .snapshot
                        .graph
                        .graph
                        .get_node(id)
                        .ok()
                        .map_or(2, |node| node.strip_channels());
                    let raw_levels = state.node_meters.channel_levels(id);
                    let raw_clips = state.node_meters.channel_clips(id);
                    (
                        channels,
                        [
                            raw_levels.and_then(|levels| levels.first().copied()),
                            raw_levels.and_then(|levels| levels.get(1).copied()),
                        ],
                        [
                            raw_clips.first().copied().unwrap_or(false),
                            raw_clips.get(1).copied().unwrap_or(false),
                        ],
                    )
                };
                window.with_content_mask(Some(mask), |window| {
                    paint_flyout_meter(bounds, channels, levels, clips, window);
                });
                self.painted_tracks.set(self.painted_tracks.get() + 1);
            }
        });
    }
}

/// How many meter bars the flyout draws for a strip: one for mono nodes,
/// two otherwise.
fn flyout_meter_count(channels: usize) -> usize {
    channels.clamp(1, 2)
}

/// Computes the bounds for channel `channel` inside `bounds`, centered when a
/// mono strip shows a single bar.
fn flyout_meter_track(bounds: Bounds<Pixels>, channel: usize, count: usize) -> Bounds<Pixels> {
    let total_w = count as f32 * METER_BAR_WIDTH + count.saturating_sub(1) as f32 * METER_BAR_GAP;
    let start_x = bounds.left() + (bounds.size.width - px(total_w)) * 0.5;
    let left = start_x + px(channel as f32 * (METER_BAR_WIDTH + METER_BAR_GAP));
    Bounds::new(
        point(left, bounds.top()),
        size(px(METER_BAR_WIDTH), bounds.size.height),
    )
}

/// One slim bar for mono strips or two for stereo, with a clip lamp above
/// each — the flyout's meter footprint, painting the same `meter_spans`
/// segmentation as every other surface (design 17 D1) under the main mixer's
/// clip convention: the lamp sits at the loud end of the track and lights
/// while a clip latches; clicking the strip resets it.
fn paint_flyout_meter(
    bounds: Bounds<Pixels>,
    channels: usize,
    levels: [Option<DisplayLevel>; 2],
    clips: [bool; 2],
    window: &mut Window,
) {
    let count = flyout_meter_count(channels);
    for (channel, clip) in clips.iter().take(count).enumerate() {
        let track = flyout_meter_track(bounds, channel, count);
        match levels.get(channel).copied().flatten() {
            Some(level) => paint_meter_fill(track, level, theme::meter::TRACK, window),
            None => window.paint_quad(fill(track, theme::meter::TRACK)),
        }
        paint_clip_lamp(track, Axis::Vertical, *clip, window);
    }
}
