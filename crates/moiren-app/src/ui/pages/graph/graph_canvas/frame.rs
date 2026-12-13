use std::sync::Arc;

use gpui_kit::{Bounds, Pixels, Point, Size, point, px, size};

use super::{
    Camera, CanvasWorld, ConnectionCandidate, ConnectionTarget, NodeLayout, RecordAction,
    WireCurve, WireGeometry,
};
use crate::ui::theme;

#[derive(Debug, PartialEq)]
pub enum HitTarget<'a> {
    Port(PortTarget),
    /// A knob dial on a card body; knobs win over the card so drags
    /// adjust the value instead of moving the node.
    Knob {
        node: &'a str,
        control: super::KnobControl,
    },
    /// The header's expander glyph; opens the node detail window.
    Expand {
        node: &'a str,
    },
    /// A source/sink card's binding chip; opens the endpoint menu.
    Chip {
        node: &'a str,
    },
    Application {
        node: &'a str,
        index: usize,
        row: super::ApplicationRowLayout,
        control: super::super::virtual_apps::RowControl,
    },
    MatrixCell {
        node: &'a str,
        output: usize,
        input: usize,
    },
    /// A recorder card's transport slot; the action is the affordance the
    /// phase offers at this position, so the click and the paint agree.
    CardAction {
        node: &'a str,
        action: RecordAction,
    },
    /// A media playlist card's inner control. Inner controls win over the
    /// card (the application-row rule): a press must never start a card
    /// drag, and the list window keeps the wheel for itself.
    Media {
        node: &'a str,
        control: super::MediaControl,
    },
    /// A card's meter column, lamp included: a press here resets the node's
    /// clip latch, exactly as a press on a mixer strip's meter track does.
    /// Meters win over the card so that press never starts a card drag.
    Meter {
        node: &'a str,
    },
    /// A faulted card's "!" badge; opens the fault detail popover.
    Badge {
        node: &'a str,
    },
    Node(&'a str),
    Wire(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortDirection {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortTarget {
    pub id: moiren_core::graph::PortId,
    pub direction: PortDirection,
}

pub struct CanvasFrame {
    pub world: Arc<CanvasWorld>,
    pub camera: Camera,
    pub bounds: Bounds<Pixels>,
    /// Local slider positions still ahead of the cached graph snapshot.
    pub(in crate::ui::pages::graph) fader_values: super::super::card_fader::Values,
    pub nodes: Vec<NodeLayout>,
    pub wires: Vec<WireGeometry>,
    pub application_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
    pub media_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
}

impl CanvasFrame {
    pub fn new(world: Arc<CanvasWorld>, mut camera: Camera, bounds: Bounds<Pixels>) -> Self {
        if !camera.adjusted {
            camera.fit(bounds.size, world.graph_bounds);
        }
        Self {
            nodes: world
                .nodes
                .iter()
                .map(|node| NodeLayout::new(node).project(camera))
                .collect(),
            wires: world
                .wires
                .iter()
                .map(|wire| WireCurve::new(wire.from, wire.to).project(camera))
                .collect(),
            fader_values: Default::default(),
            application_scroll: Default::default(),
            media_scroll: Default::default(),
            world,
            camera,
            bounds,
        }
    }

    pub(in crate::ui::pages::graph) fn fader_value(&self, node: &super::CanvasNode) -> Option<f32> {
        self.fader_values.get(&node.node_id?).copied()
    }

    pub(in crate::ui::pages::graph) fn fader_text<'a>(
        &self,
        node: &super::CanvasNode,
        knob: &'a super::CardKnob,
    ) -> std::borrow::Cow<'a, str> {
        match self.fader_value(node) {
            Some(value) => knob
                .control
                .value_text(knob.control.value_at(f64::from(value)))
                .into(),
            None => knob.value_text.as_str().into(),
        }
    }

    pub fn scroll_for(&self, node: &super::CanvasNode) -> f32 {
        node.node_id
            .and_then(|id| self.application_scroll.get(&id).copied())
            .unwrap_or(0.)
    }

    /// A media card's unscaled list offset. The scroll map arrives empty at
    /// construction and is filled from the shell's snapshot at prepaint,
    /// exactly like `application_scroll`.
    pub fn media_scroll(&self, node: moiren_core::graph::NodeId) -> f32 {
        self.media_scroll.get(&node).copied().unwrap_or(0.)
    }

    pub fn scrollable_application_list(
        &self,
        position: Point<Pixels>,
    ) -> Option<(moiren_core::graph::NodeId, f32, f32)> {
        let (x, y) = self.local_position((f32::from(position.x), f32::from(position.y)));
        let cursor = point(x, y);
        if !self.viewport().contains(&cursor) {
            return None;
        }
        let (node, layout) = self
            .world
            .nodes
            .iter()
            .zip(&self.nodes)
            .rev()
            .find(|(_, layout)| layout.card.contains(&cursor))?;
        if !layout.virtual_fader || !layout.application_list().contains(&cursor) {
            return None;
        }
        let limit = layout.application_scroll_limit(node.application_rows.len());
        (limit > 0.).then_some((node.node_id?, limit, layout.scale))
    }

    /// The media list window under `position` that can still scroll: the
    /// node, the remaining scroll range (unscaled, the offsets' own unit)
    /// and the layout's scale, so the wheel delta can be turned into
    /// unscaled offsets too. `None` keeps the wheel on the canvas's own
    /// pan/zoom policy.
    pub fn scrollable_media_list(
        &self,
        position: Point<Pixels>,
    ) -> Option<(moiren_core::graph::NodeId, f32, f32)> {
        let (x, y) = self.local_position((f32::from(position.x), f32::from(position.y)));
        let cursor = point(x, y);
        if !self.viewport().contains(&cursor) {
            return None;
        }
        let (node, layout) = self
            .world
            .nodes
            .iter()
            .zip(&self.nodes)
            .rev()
            .find(|(_, layout)| layout.card.contains(&cursor))?;
        let media = layout.media.as_ref()?;
        if !media.list.contains(&cursor) {
            return None;
        }
        let limit = super::MediaLayout::scroll_limit(node.media.as_ref()?.tracks.len());
        (limit > 0.).then_some((node.node_id?, limit, media.scale))
    }
    pub fn local_position(&self, window: (f32, f32)) -> (f32, f32) {
        (
            window.0 - f32::from(self.bounds.origin.x),
            window.1 - f32::from(self.bounds.origin.y),
        )
    }

    pub fn viewport(&self) -> Bounds<f32> {
        Bounds {
            origin: point(0., 0.),
            size: size(
                f32::from(self.bounds.size.width),
                f32::from(self.bounds.size.height),
            ),
        }
    }

    fn port_at(&self, index: usize, local: (f32, f32)) -> Option<PortTarget> {
        let node = &self.world.nodes[index];
        let layout = &self.nodes[index];
        let radius = (crate::ui::theme::card::PORT_SOCKET * layout.scale / 2. + 3.).max(8.);
        node.input_ports
            .iter()
            .zip(&layout.inputs)
            .map(|(port, &anchor)| {
                (
                    PortTarget {
                        id: port.id,
                        direction: PortDirection::Input,
                    },
                    anchor,
                )
            })
            .chain(
                node.output_ports
                    .iter()
                    .zip(&layout.outputs)
                    .map(|(port, &anchor)| {
                        (
                            PortTarget {
                                id: port.id,
                                direction: PortDirection::Output,
                            },
                            anchor,
                        )
                    }),
            )
            .filter_map(|(target, anchor)| {
                let distance = (anchor.0 - local.0).hypot(anchor.1 - local.1);
                (distance <= radius).then_some((target, distance))
            })
            .min_by(|(_, left), (_, right)| left.total_cmp(right))
            .map(|(target, _)| target)
    }

    pub fn hit_test(&self, window: (f32, f32)) -> Option<HitTarget<'_>> {
        let local = self.local_position(window);
        if !self.viewport().contains(&point(local.0, local.1)) {
            return None;
        }
        for (index, layout) in self.nodes.iter().enumerate().rev() {
            let node = &self.world.nodes[index];
            if let Some(port) = self.port_at(index, local) {
                return Some(HitTarget::Port(port));
            }
            if layout.expand.contains(&point(local.0, local.1)) {
                return Some(HitTarget::Expand { node: &node.id });
            }
            for (knob, knob_layout) in node.knobs.iter().zip(&layout.knobs) {
                if knob_layout.dial.contains(&point(local.0, local.1)) {
                    return Some(HitTarget::Knob {
                        node: &node.id,
                        control: knob.control,
                    });
                }
            }
            if let Some(chip) = &layout.chip {
                let cursor = point(local.0, local.1);
                if chip.bounds.contains(&cursor) {
                    return Some(HitTarget::Chip { node: &node.id });
                }
            }
            if let Some((matrix, bounds)) = node.matrix.as_ref().zip(layout.matrix) {
                let cap = crate::ui::theme::card::MATRIX_LIMIT;
                for (output, row) in matrix.iter().enumerate().take(cap) {
                    for input in 0..row.len().min(cap) {
                        if super::matrix_cell(bounds, layout.scale, output, input)
                            .contains(&point(local.0, local.1))
                        {
                            return Some(HitTarget::MatrixCell {
                                node: &node.id,
                                output,
                                input,
                            });
                        }
                    }
                }
            }
            // Transport slots only hit while the phase offers them; the
            // strip paints the others dimmed, so a muted button never
            // answers a press. Slots win over the card beneath.
            if let Some(strip) = layout.recording.as_ref()
                && let Some(recording) = node.recording.as_ref()
            {
                let slot = |bounds: &Bounds<f32>, action: RecordAction| {
                    bounds
                        .contains(&point(local.0, local.1))
                        .then(|| action.available(recording.phase))
                        .flatten()
                        .map(|action| HitTarget::CardAction {
                            node: &node.id,
                            action,
                        })
                };
                if let Some(hit) = slot(&strip.record, RecordAction::Record) {
                    return Some(hit);
                }
                if let Some(hit) = slot(&strip.pause, RecordAction::Pause) {
                    return Some(hit);
                }
                if let Some(hit) = slot(&strip.stop, RecordAction::Stop) {
                    return Some(hit);
                }
            }
            // A media card's inner controls answer before the card does (the
            // application-row rule), in paint order: transport, mode, the
            // console (waveform strip, then the identity block — the cover
            // tile before the title rows it overlaps), the footer actions,
            // then the visible rows — handle, remove, body — with the
            // window's blank rest as the wheel/drop target.
            if let (Some(media), Some(media_layout)) = (node.media.as_ref(), layout.media.as_ref())
            {
                let cursor = point(local.0, local.1);
                let slot = |bounds: &Bounds<f32>, control: super::MediaControl| {
                    bounds.contains(&cursor).then_some(HitTarget::Media {
                        node: &node.id,
                        control,
                    })
                };
                for (bounds, control) in [
                    (&media_layout.prev, super::MediaControl::Prev),
                    (&media_layout.play, super::MediaControl::PlayPause),
                    (&media_layout.next, super::MediaControl::Next),
                    (&media_layout.mode, super::MediaControl::Mode),
                ] {
                    if let Some(hit) = slot(bounds, control) {
                        return Some(hit);
                    }
                }
                for (bounds, control) in [
                    (&media_layout.wave, super::MediaControl::Seek),
                    (&media_layout.cover, super::MediaControl::NowPlaying),
                    (&media_layout.now_playing, super::MediaControl::NowPlaying),
                ] {
                    if let Some(hit) = slot(bounds, control) {
                        return Some(hit);
                    }
                }
                for (bounds, control) in [
                    (
                        &media_layout.playlist_chip,
                        super::MediaControl::PlaylistChip,
                    ),
                    (&media_layout.import_files, super::MediaControl::ImportFiles),
                    (
                        &media_layout.import_folder,
                        super::MediaControl::ImportFolder,
                    ),
                    (&media_layout.clear, super::MediaControl::Clear),
                ] {
                    if let Some(hit) = slot(bounds, control) {
                        return Some(hit);
                    }
                }
                if media_layout.list.contains(&cursor) {
                    let scroll = node.node_id.map_or(0., |id| self.media_scroll(id));
                    let tracks = media.tracks.len();
                    for index in 0..tracks {
                        let row = media_layout.row(tracks, index, scroll);
                        // Rows keep their rects past the window (the paint
                        // clips), so the walk skips the ones scrolled off
                        // the top and stops at the first wholly below it.
                        if row.bounds.bottom() <= media_layout.list.origin.y {
                            continue;
                        }
                        if row.bounds.origin.y >= media_layout.list.bottom() {
                            break;
                        }
                        let control = if row.handle.contains(&cursor) {
                            Some(super::MediaControl::Handle { index })
                        } else if row.remove.contains(&cursor) {
                            Some(super::MediaControl::Remove { index })
                        } else if row.bounds.contains(&cursor) {
                            Some(super::MediaControl::Row { index })
                        } else {
                            None
                        };
                        if let Some(control) = control {
                            return Some(HitTarget::Media {
                                node: &node.id,
                                control,
                            });
                        }
                    }
                    return Some(HitTarget::Media {
                        node: &node.id,
                        control: super::MediaControl::List,
                    });
                }
            }
            // The card's meter column, clip lamp included, answers its own
            // presses before the card does: the reset must not also start a
            // card drag or a selection. The painted lamp sits a few pixels
            // above the column, so the hit rect reaches up to it.
            if layout.virtual_fader {
                use super::super::virtual_apps::hit_row;
                let cursor = point(local.0, local.1);
                let meter = self.window_rect(layout.meter);
                let pointer = point(px(window.0), px(window.1));
                if super::super::graph_canvas_view::card_clip_hit(
                    meter,
                    node.channels,
                    layout.scale,
                    pointer,
                ) {
                    return Some(HitTarget::Meter { node: &node.id });
                }
                if layout.application_list().contains(&cursor) {
                    let scroll = self.scroll_for(node);
                    for (position, &index) in node.application_rows.iter().enumerate() {
                        let row =
                            layout.application_row(node.application_rows.len(), position, scroll);
                        if row.bounds.contains(&cursor) {
                            return Some(HitTarget::Application {
                                node: &node.id,
                                index,
                                row,
                                control: hit_row(self, row, layout.scale, cursor),
                            });
                        }
                    }
                }
            }
            let meter_hit = Bounds {
                origin: layout.meter.origin - point(0., theme::card::METER_LAMP_REACH),
                size: size(
                    layout.meter.size.width,
                    layout.meter.size.height + theme::card::METER_LAMP_REACH,
                ),
            };
            if !layout.virtual_fader && meter_hit.contains(&point(local.0, local.1)) {
                return Some(HitTarget::Meter { node: &node.id });
            }
            // The "!" badge only exists on a faulted card, so the gate and
            // the paint agree; it wins over the card beneath it.
            if node.faulted && layout.badge.contains(&point(local.0, local.1)) {
                return Some(HitTarget::Badge { node: &node.id });
            }
            if layout.card.contains(&point(local.0, local.1)) {
                return Some(HitTarget::Node(&node.id));
            }
        }
        self.wires
            .iter()
            .enumerate()
            .rev()
            .map(|(index, geometry)| (index, geometry.distance(local)))
            .filter(|(_, distance)| *distance <= 6.)
            .min_by(|first, second| first.1.total_cmp(&second.1))
            .map(|(index, _)| HitTarget::Wire(&self.world.wires[index].id))
    }

    pub fn port_position(&self, port: PortTarget) -> Option<(f32, f32)> {
        self.world
            .nodes
            .iter()
            .zip(&self.nodes)
            .find_map(|(node, layout)| match port.direction {
                PortDirection::Input => node
                    .input_ports
                    .iter()
                    .position(|candidate| candidate.id == port.id)
                    .and_then(|index| layout.inputs.get(index).copied()),
                PortDirection::Output => node
                    .output_ports
                    .iter()
                    .zip(&layout.outputs)
                    .find(|(candidate, _)| candidate.id == port.id)
                    .map(|(_, &anchor)| anchor),
            })
    }

    /// Where a connection drag from `drag` would land at `window`: the
    /// port under the cursor when one is hit (any direction —
    /// same-direction targets come back `Incompatible` so the verdict can
    /// be painted), else the topmost card under the cursor resolves to its
    /// compatible port (or creates a new Bus input): the input nearest the cursor for an output drag,
    /// the output for an input drag (design 18 A2). `None` when nothing
    /// compatible is under the cursor; the drag simply cancels, as before.
    pub fn connection_candidate(
        &self,
        window: (f32, f32),
        drag: PortTarget,
    ) -> Option<ConnectionCandidate> {
        let local = self.local_position(window);
        if !self.viewport().contains(&point(local.0, local.1)) {
            return None;
        }
        for (index, layout) in self.nodes.iter().enumerate().rev() {
            let node = &self.world.nodes[index];
            if let Some(target) = self.port_at(index, local) {
                let node_id = node.node_id?;
                return Some(self.world.resolve_candidate(drag, target, node_id, false));
            }
            if layout.card.contains(&point(local.0, local.1)) {
                let node_id = node.node_id?;
                if node.is_bus && drag.direction == PortDirection::Output {
                    return Some(self.world.resolve_bus_append(drag, node_id, node.channels));
                }
                let target = match drag.direction {
                    // Body drops never land on a sidechain input (design 27):
                    // only the main inputs compete for the nearest anchor,
                    // however close the cursor sits to a sidechain port. The
                    // filter runs on the paired record so anchors keep their
                    // port mapping.
                    PortDirection::Output => node
                        .input_ports
                        .iter()
                        .zip(&layout.inputs)
                        .filter(|(port, _)| port.kind == moiren_core::graph::PortKind::Main)
                        .min_by(|(_, a), (_, b)| {
                            (a.0 - local.0)
                                .hypot(a.1 - local.1)
                                .total_cmp(&(b.0 - local.0).hypot(b.1 - local.1))
                        })
                        .map(|(port, _)| PortTarget {
                            id: port.id,
                            direction: PortDirection::Input,
                        }),
                    PortDirection::Input => node
                        .output_ports
                        .iter()
                        .zip(&layout.outputs)
                        .min_by(|(_, a), (_, b)| {
                            (a.1 - local.1).abs().total_cmp(&(b.1 - local.1).abs())
                        })
                        .map(|(port, _)| PortTarget {
                            id: port.id,
                            direction: PortDirection::Output,
                        }),
                }?;
                return Some(self.world.resolve_candidate(drag, target, node_id, true));
            }
        }
        None
    }

    pub fn candidate_position(&self, candidate: ConnectionCandidate) -> Option<(f32, f32)> {
        match candidate.target {
            ConnectionTarget::Port(port) => self.port_position(port),
            ConnectionTarget::NewBusInput => self
                .world
                .nodes
                .iter()
                .find(|node| node.node_id == Some(candidate.node))
                .map(|node| {
                    self.camera.world_to_canvas((
                        node.x,
                        node.y
                            + node.port_offset()
                            + node.input_ports.len() as f32 * crate::ui::theme::card::PORT_SPACING,
                    ))
                }),
        }
    }

    pub fn overview(&self, viewport: Size<f32>) -> Overview {
        let visible = self.camera.visible_world(self.viewport().size);
        let content = self.world.graph_bounds.union(&visible);
        let padding = 3.;
        let zoom = ((viewport.width - padding * 2.).max(1.) / content.size.width.max(1.))
            .min((viewport.height - padding * 2.).max(1.) / content.size.height.max(1.));
        let camera = Camera {
            pan_x: (viewport.width - content.size.width * zoom) / 2. - content.origin.x * zoom,
            pan_y: (viewport.height - content.size.height * zoom) / 2. - content.origin.y * zoom,
            zoom,
            adjusted: true,
        };
        Overview {
            viewport: camera.project_rect(visible),
            camera,
        }
    }

    pub fn window_rect(&self, local: Bounds<f32>) -> Bounds<Pixels> {
        Bounds {
            origin: self.bounds.origin + point(px(local.origin.x), px(local.origin.y)),
            size: size(px(local.size.width), px(local.size.height)),
        }
    }
}

pub struct Overview {
    pub camera: Camera,
    pub viewport: Bounds<f32>,
}
