use std::sync::Arc;

use super::layout::MediaRowLayout;
use super::{
    ApplicationRowLayout, Camera, CanvasFrame, CanvasWire, CanvasWorld, ConnectionTarget,
    HitTarget, MediaControl, MediaLayout, NodeLayout, WireCurve, node,
};
use crate::ui::theme;
use gpui_kit::{Bounds, Path, Pixels, point, px, size};

/// Real node and port identities for wire fixtures; the IDs are opaque
/// outside moiren-core, so harvest them from one throwaway graph (its id
/// counter makes the two nodes' ids distinct).
fn id_fixture() -> (
    (moiren_core::graph::NodeId, moiren_core::graph::PortId),
    (moiren_core::graph::NodeId, moiren_core::graph::PortId),
) {
    use moiren_core::graph::NodeKind;
    let mut graph = moiren_core::graph::LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let source_port = graph.get_node(source).unwrap().outputs()[0].id();
    let sink_port = graph.get_node(sink).unwrap().inputs()[0].id();
    ((source, source_port), (sink, sink_port))
}

fn assert_close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
}

fn assert_position(actual: (f32, f32), expected: (f32, f32)) {
    assert_close(actual.0, expected.0);
    assert_close(actual.1, expected.1);
}

fn viewport() -> Bounds<Pixels> {
    Bounds {
        origin: point(px(83.), px(117.)),
        size: size(px(1000.), px(700.)),
    }
}

#[test]
fn the_card_meter_column_and_its_clip_lamp_hit_the_meter() {
    // The card's meter column owns its presses: a press on the bars or on
    // the clip lamp above them resets the node's clip latch and must not be
    // read as a press on the card (which would start a drag or a selection).
    let world = world();
    let frame = CanvasFrame::new(
        world,
        Camera {
            adjusted: true,
            ..Camera::default()
        },
        viewport(),
    );
    let layout = &frame.nodes[0];
    let node = frame.world.nodes[0].id.as_str();
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    assert_eq!(hit(&layout.meter), Some(HitTarget::Meter { node }));
    // The lamp paints `METER_LAMP_REACH` above the column and is part of the
    // target: a few pixels up from the column's top edge is still the meter.
    let lamp = Bounds {
        origin: layout.meter.origin + point(0., -theme::card::METER_LAMP_REACH / 2.),
        size: size(layout.meter.size.width, 1.),
    };
    assert_eq!(hit(&lamp), Some(HitTarget::Meter { node }));
    // Left of the column is the card body again.
    let body = Bounds {
        origin: layout.meter.origin - point(theme::card::METER_GUTTER, 0.),
        size: size(4., 4.),
    };
    assert_eq!(hit(&body), Some(HitTarget::Node(node)));
}

#[test]
fn virtual_input_reserves_separate_binding_gain_and_clip_hits() {
    use crate::service::{ExportDirection, ExportIntent};
    use crate::ui::pages::graph::geometry::{RowControl, hit_row};
    use moiren_core::graph::NodeKind;
    use moiren_engine::node::VirtualEndpointId;

    let mut snapshot = crate::service::snapshot(&crate::service::ServiceContext::default());
    let graph = Arc::make_mut(&mut snapshot.graph);
    let source = graph.node_of_kind(NodeKind::Source).unwrap().0.id();
    let sink = graph.node_of_kind(NodeKind::Sink).unwrap().0.id();
    graph.exports = vec![
        ExportIntent {
            endpoint_id: VirtualEndpointId::from_bytes([1; 16]),
            direction: ExportDirection::Playback,
            name: "Game audio".into(),
            channels: 2,
            enabled: true,
            binding: Some(source),
        },
        ExportIntent {
            endpoint_id: VirtualEndpointId::from_bytes([2; 16]),
            direction: ExportDirection::Microphone,
            name: "Virtual microphone".into(),
            channels: 2,
            enabled: true,
            binding: Some(sink),
        },
    ];
    let project = |snapshot: &crate::service::AppSnapshot| {
        let positions = [(source, (32., 80.)), (sink, (350., 80.))].into();
        let world = Arc::new(CanvasWorld::positioned(
            snapshot,
            &positions,
            &Default::default(),
        ));
        let camera = Camera {
            pan_x: 13.,
            pan_y: 21.,
            zoom: 0.75,
            adjusted: true,
        };
        CanvasFrame::new(world, camera, viewport())
    };
    let frame = project(&snapshot);
    let index = |node| {
        frame
            .world
            .nodes
            .iter()
            .position(|card| card.node_id == Some(node))
            .unwrap()
    };
    let source_index = index(source);
    let chip = frame.nodes[source_index].chip.as_ref().unwrap();
    let hit = |bounds| {
        let center = frame.window_rect(bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    let node = frame.world.nodes[source_index].id.as_str();
    assert_eq!(hit(chip.bounds), Some(HitTarget::Chip { node }));
    let layout = &frame.nodes[source_index];
    assert!(layout.virtual_fader);
    let knob = &layout.knobs[0];
    assert!(!knob.dial.intersects(&layout.meter));
    let axis = layout.fader_axis(&frame, knob.dial);
    let meter = frame.window_rect(layout.meter);
    assert_close(axis.center(1.), f32::from(meter.top()));
    assert_close(axis.center(0.), f32::from(meter.bottom()));
    assert_close(knob.value.bounds.top(), chip.bounds.top());
    assert_close(
        knob.value.bounds.center().x,
        layout.meter.union(&knob.dial).center().x,
    );
    assert_close(layout.meter.bottom(), layout.application_list().bottom());
    assert_eq!(frame.world.nodes[source_index].knobs[0].value_text, "+0.0");
    assert_eq!(
        hit(knob.dial),
        Some(HitTarget::Knob {
            node,
            control: super::KnobControl::VirtualInputGain
        })
    );
    assert_eq!(hit(layout.meter), Some(HitTarget::Node(node)));
    let clip = point(
        meter.left() + px(theme::card::METER_W * layout.scale / 2.),
        meter.top() - px((theme::card::METER_LAMP_REACH - 1.5) * layout.scale),
    );
    assert_eq!(
        frame.hit_test((f32::from(clip.x), f32::from(clip.y))),
        Some(HitTarget::Meter { node })
    );
    // The application row reserves its icon column for the mute toggle: the
    // column spans the row's full height, so a press above the glyph is
    // still the icon, and the fader and grip keep their own hits.
    let row = layout.application_row(1, 0, 0.);
    assert_eq!(
        hit_row(&frame, row, layout.scale, row.icon.center()),
        RowControl::Icon
    );
    let above_glyph = point(row.icon.center().x, row.bounds.origin.y + 1.);
    assert_eq!(
        hit_row(&frame, row, layout.scale, above_glyph),
        RowControl::Icon
    );
    assert_eq!(
        hit_row(&frame, row, layout.scale, row.fader.center()),
        RowControl::Gain
    );
    assert_eq!(
        hit_row(&frame, row, layout.scale, row.handle.center()),
        RowControl::Handle
    );
    assert!(!frame.nodes[index(sink)].virtual_fader);
    for binding in [Some(source), None] {
        let export = &mut Arc::make_mut(&mut snapshot.graph).exports[0];
        export.enabled = binding.is_none();
        export.binding = binding;
        assert!(
            project(&snapshot)
                .nodes
                .iter()
                .all(|card| !card.virtual_fader)
        );
    }
}

/// The move drag's ghost paints the list's row shifted under the pointer
/// through [`ApplicationRowLayout::translated`]: every rect must ride the
/// same offset, or the ghost's grip, icon and fader stop matching the row
/// it left.
#[test]
fn translated_row_layout_moves_every_rect_by_the_same_offset() {
    let list = Bounds {
        origin: point(40., 60.),
        size: size(300., 200.),
    };
    let row = ApplicationRowLayout::new(list, 0.8, 2, 7.);
    let ghost = row.translated(23., -17.);
    for (shifted, original) in [
        (ghost.bounds, row.bounds),
        (ghost.handle, row.handle),
        (ghost.icon, row.icon),
        (ghost.fader, row.fader),
    ] {
        assert_close(shifted.origin.x, original.origin.x + 23.);
        assert_close(shifted.origin.y, original.origin.y - 17.);
        assert_close(shifted.size.width, original.size.width);
        assert_close(shifted.size.height, original.size.height);
    }
}

fn world() -> Arc<CanvasWorld> {
    let mut source = node("source", "Input", "Device")
        .at(-200., 40.)
        .ports(false, true);
    let mut sink = node("sink", "Output", "Device")
        .at(420., 340.)
        .ports(true, false);
    source.input_count = 0;
    sink.input_count = 1;
    let ((src, src_port), (dst, dst_port)) = id_fixture();
    sink.input_count = 1;
    sink.input_ports = vec![super::CanvasPort {
        id: dst_port,
        kind: moiren_core::graph::PortKind::Main,
        mark: crate::ui::ports::InputMark::Main,
        channels: 2,
        connected_channels: None,
    }];
    let wire = CanvasWire {
        id: "edge".into(),
        source: source.id.clone(),
        destination: sink.id.clone(),
        src,
        dst,
        src_port,
        dst_port,
        from: NodeLayout::new(&source).outputs[0],
        to: NodeLayout::new(&sink).inputs[0],
        tint: None,
    };
    Arc::new(CanvasWorld::new(vec![source, sink], vec![wire]))
}

fn triangle_area(path: &Path<Pixels>) -> f32 {
    path.vertices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|vertices| {
            let first = vertices[0].xy_position;
            let second = vertices[1].xy_position;
            let third = vertices[2].xy_position;
            ((f32::from(second.x - first.x) * f32::from(third.y - first.y)
                - f32::from(second.y - first.y) * f32::from(third.x - first.x))
            .abs())
                / 2.
        })
        .sum()
}

#[test]
fn curved_wire_mesh_does_not_fill_the_curve_interior() {
    let path = WireCurve::new((200., 600.), (220., 100.))
        .project(Camera::default())
        .stroke(1.6, (0., 0.))
        .unwrap();
    let area = triangle_area(&path);
    assert!(
        area < 1200.,
        "a thin 500px wire must not fill a fan: {area}"
    );
}

#[test]
fn normal_manual_zoom_obeys_the_same_limits_for_direct_and_relative_steps() {
    let mut camera = Camera::default();
    camera.zoom_at(20., (300., 200.));
    assert_eq!(camera.zoom, 2.);
    camera.zoom_at(0., (300., 200.));
    assert_eq!(camera.zoom, 0.25);
    camera.zoom_by(0.5, (300., 200.));
    assert_eq!(camera.zoom, 0.25);
    camera.zoom_by(100., (300., 200.));
    assert_eq!(camera.zoom, 2.);
}

#[test]
fn relative_zoom_does_not_reverse_direction_for_legacy_saved_camera() {
    let mut camera = Camera {
        zoom: 4.,
        adjusted: true,
        ..Camera::default()
    };
    let anchor = (418.25, 271.75);
    let world = camera.canvas_to_world(anchor);
    camera.zoom_by(1.1, anchor);
    assert_eq!(camera.zoom, 4.);
    assert_position(camera.world_to_canvas(world), anchor);
    camera.zoom_by(1. / 1.1, anchor);
    assert_close(camera.zoom, 4. / 1.1);
    assert_position(camera.world_to_canvas(world), anchor);
}

#[test]
fn zoom_after_large_graph_fit_preserves_direction_and_anchor() {
    let mut camera = Camera::default();
    camera.fit(
        viewport().size,
        Bounds {
            origin: point(-10000., -9000.),
            size: size(20000., 18000.),
        },
    );
    let anchor = (418.25, 271.75);
    let world = camera.canvas_to_world(anchor);
    let fitted_zoom = camera.zoom;
    camera.zoom_by(1. / 1.1, anchor);
    assert!(camera.zoom < fitted_zoom);
    assert_close(camera.zoom, fitted_zoom / 1.1);
    assert_position(camera.world_to_canvas(world), anchor);
    camera.zoom_by(1.1, anchor);
    assert_close(camera.zoom, fitted_zoom);
    assert_position(camera.world_to_canvas(world), anchor);
    assert!(camera.adjusted);
}

#[test]
fn large_graph_fit_camera_round_trips_through_project_storage() {
    use crate::project::{
        GraphDocument, PROJECT_VERSION, ProjectDocument, ProjectLayout, load_project, save_project,
    };

    let mut camera = Camera::default();
    camera.fit(
        viewport().size,
        Bounds {
            origin: point(-10000., -9000.),
            size: size(20000., 18000.),
        },
    );
    let mut document = ProjectDocument {
        exports: Vec::new(),
        processing: None,
        version: PROJECT_VERSION,
        name: "Large graph layout".into(),
        session: None,
        graph: Some(GraphDocument::default()),
        layout: ProjectLayout {
            camera_x: camera.pan_x,
            camera_y: camera.pan_y,
            zoom: camera.zoom,
            ..ProjectLayout::default()
        },
    };
    let directory = std::env::temp_dir().join(format!(
        "moiren-graph-layout-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("large-graph.moiren");
    let result = save_project(&path, &document).and_then(|()| load_project(&path));
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(result.unwrap(), document);
    for zoom in [f32::EPSILON, 0.05, 0.25, 2., 4.] {
        document.layout.zoom = zoom;
        assert!(document.layout.validate().is_ok(), "zoom {zoom}");
    }
    for zoom in [0., -0.1, f32::EPSILON / 2., 4.1, f32::NAN, f32::INFINITY] {
        document.layout.zoom = zoom;
        assert!(document.layout.validate().is_err(), "zoom {zoom}");
    }
}

#[test]
fn camera_round_trips_world_points_and_drag_deltas_at_fractional_zoom() {
    for zoom in [0.25, 0.89, 1., 2.] {
        let camera = Camera {
            pan_x: -137.5,
            pan_y: 221.25,
            zoom,
            adjusted: true,
        };
        for world in [(-450., 230.), (0., 0.), (1024.5, -781.25)] {
            let screen = camera.world_to_canvas(world);
            assert_position(camera.canvas_to_world(screen), world);
            let delta = camera.canvas_delta_to_world((37., -19.));
            assert_position(
                camera.world_to_canvas((world.0 + delta.0, world.1 + delta.1)),
                (screen.0 + 37., screen.1 - 19.),
            );
        }
    }
}

#[test]
fn zoom_preserves_pointer_and_toolbar_center_at_clamped_limits() {
    let anchor = (418.25, 271.75);
    let mut camera = Camera {
        pan_x: -120.,
        pan_y: 54.,
        zoom: 0.89,
        adjusted: true,
    };
    let world = camera.canvas_to_world(anchor);
    for zoom in [0.25, 1.13, 20., 0.] {
        camera.zoom_at(zoom, anchor);
        assert_position(camera.world_to_canvas(world), anchor);
    }
    let center = camera.canvas_to_world((500., 350.));
    camera.zoom_around_center(Some((1000., 700.)), 1.1);
    assert_position(camera.world_to_canvas(center), (500., 350.));
}

#[test]
fn nonfinite_input_cannot_poison_camera_geometry() {
    let mut camera = Camera::default();
    for factor in [f32::NAN, f32::INFINITY, -1., 0.] {
        camera.zoom_by(factor, (100., 100.));
    }
    camera.zoom_at(f32::NAN, (100., 100.));
    camera.pan_by(f32::INFINITY, 0.);
    assert_eq!(camera, Camera::default());
}

#[test]
fn fit_uses_actual_graph_bounds_without_including_world_origin() {
    let mut source = node("source", "Input", "Device").at(5000., 6000.);
    source.output_count = 1;
    let graph = CanvasWorld::new(vec![source], Vec::new());
    let mut camera = Camera::default();
    camera.fit(viewport().size, graph.graph_bounds);
    let projected = camera.project_rect(graph.graph_bounds);
    assert!(camera.zoom >= 0.99);
    assert!(projected.origin.x >= 24. && projected.origin.y >= 72.);
    assert!(projected.origin.x + projected.size.width <= 976.);
    assert!(projected.origin.y + projected.size.height <= 676.);
}

#[test]
fn fit_can_show_graphs_larger_than_manual_zoom_range_and_tiny_viewports() {
    for canvas in [size(px(1000.), px(700.)), size(px(40.), px(30.))] {
        let graph = Bounds {
            origin: point(-10000., -9000.),
            size: size(20000., 18000.),
        };
        let mut camera = Camera::default();
        camera.fit(canvas, graph);
        assert!(camera.zoom < 0.25 && camera.zoom > 0.);
        let projected = camera.project_rect(graph);
        assert!(projected.origin.x >= 0. && projected.origin.y >= 0.);
        assert!(projected.origin.x + projected.size.width <= f32::from(canvas.width) + 0.001);
        assert!(projected.origin.y + projected.size.height <= f32::from(canvas.height) + 0.001);
    }
}

#[test]
fn layout_scales_fonts_ports_and_card_together_without_font_floors() {
    let mut bus = node("bus", "Bus", "3 inputs")
        .at(180., -60.)
        .ports(true, true);
    bus.input_count = 3;
    let world = NodeLayout::new(&bus);
    assert!(world.card.size.height > 105.);
    for zoom in [0.25, 0.89, 2.] {
        let camera = Camera {
            pan_x: 71.,
            pan_y: -24.,
            zoom,
            adjusted: true,
        };
        let layout = world.project(camera);
        assert_close(layout.title.font_size, world.title.font_size * zoom);
        assert_close(layout.detail.font_size, world.detail.font_size * zoom);
        assert_close(
            layout.input_hints[0].font_size,
            world.input_hints[0].font_size * zoom,
        );
        assert_close(layout.card.size.height, world.card.size.height * zoom);
        for (index, anchor) in layout.inputs.iter().enumerate() {
            assert_position(*anchor, camera.world_to_canvas(world.inputs[index]));
            assert!(layout.card.contains(&point(anchor.0, anchor.1)));
        }
        assert_position(layout.outputs[0], camera.world_to_canvas(world.outputs[0]));
    }
}

#[test]
fn header_and_vertical_meter_leave_the_lower_port_band_clear() {
    let mut card = node("compressor", "Compressor", "L/R").ports(true, true);
    for reduction in [false, true] {
        card.gain_reduction = reduction;
        let layout = NodeLayout::new(&card);
        assert_close(layout.header.size.width, layout.card.size.width);
        assert_close(layout.header.size.height, theme::card::HEADER_H);
        assert_close(layout.icon.left(), layout.body.left());
        assert!(layout.title.bounds.right() < layout.badge.left());
        assert!(layout.badge.right() < layout.expand.left());
        assert!(layout.body.right() < layout.meter.left());
        assert!(layout.meter.size.height > layout.meter.size.width);
        assert_close(layout.meter.top(), layout.body.top());
        assert_close(layout.meter.bottom(), layout.body.bottom());
        assert!(layout.input_hints[0].bounds.top() > layout.meter.bottom());
        assert_close(layout.inputs[0].1, layout.outputs[0].1);
        if let Some(rail) = layout.reduction {
            assert!(layout.body.right() < rail.left());
            assert!(rail.right() < layout.meter.left());
            assert!(rail.size.width < theme::card::METER_W);
            assert_close(layout.meter.left() - rail.right(), 1.);
        }
    }
}

#[test]
fn ports_ride_the_card_wherever_it_sits_in_the_world() {
    // The port rail is an offset from the card top, never from the world
    // origin: a card deep in the world keeps its dots on its own edges. The
    // old formula added `node.y` twice, which the clamp hid at y <= 0.
    for (x, y) in [(0., 0.), (320., 540.), (-410., 1280.)] {
        let mut card = node("gain", "Gain", "L/R").at(x, y).ports(true, true);
        card.body_height = theme::card::KNOB_BODY_H;
        let layout = NodeLayout::new(&card);
        let expected = y + card.port_offset();
        assert_position(layout.inputs[0], (x, expected));
        assert_position(layout.outputs[0], (x + card.width(), expected));
        assert_close(
            layout.card.origin.y + layout.card.size.height,
            expected + theme::card::PORT_BOTTOM,
        );
        assert_close(
            layout.input_hints[0].bounds.origin.y,
            expected - theme::card::HINT_SIZE / 2. - 1.,
        );
        assert!(layout.card.contains(&point(x + 1., expected)));
    }
}

#[test]
fn second_output_is_visible_and_has_its_own_hit_target_at_fit_zoom() {
    use super::{CanvasPort, PortDirection, PortTarget};
    use moiren_core::graph::{LogicalGraph, NodeKind};
    let mut graph = LogicalGraph::new();
    let id = graph.create_node(NodeKind::ChannelSplitter, 2).unwrap();
    let second = graph.get_node(id).unwrap().outputs()[1].id();
    let mut splitter = node("splitter", "Channel Splitter", "")
        .at(80., 150.)
        .ports(true, true);
    splitter.node_id = Some(id);
    splitter.output_ports = graph
        .get_node(id)
        .unwrap()
        .outputs()
        .iter()
        .map(|port| CanvasPort {
            id: port.id(),
            kind: port.kind(),
            mark: crate::ui::ports::InputMark::Main,
            channels: port.channels(),
            connected_channels: None,
        })
        .collect();
    splitter.output_count = splitter.output_ports.len();
    let world = Arc::new(CanvasWorld::new(vec![splitter], vec![]));
    for zoom in [0.25, 0.73, 1.0] {
        let camera = Camera {
            zoom,
            ..Camera::default()
        };
        let frame = CanvasFrame::new(world.clone(), camera, viewport());
        let layout = &frame.nodes[0];
        let target = PortTarget {
            id: second,
            direction: PortDirection::Output,
        };
        let anchor = layout.outputs[1];
        assert!(anchor.1 < layout.card.bottom());
        assert_position(frame.port_position(target).unwrap(), anchor);
        assert_eq!(
            frame.hit_test((
                anchor.0 + f32::from(frame.bounds.origin.x),
                anchor.1 + f32::from(frame.bounds.origin.y)
            )),
            Some(HitTarget::Port(target))
        );
    }
}

#[test]
fn adaptive_wire_geometry_tracks_the_projected_cubic_at_every_zoom() {
    for (from, to) in [
        ((0., 0.), (12., 700.)),
        ((500., 200.), (-200., 20.)),
        ((0., 0.), (800., 0.)),
        ((200., 500.), (200., 0.)),
    ] {
        let curve = WireCurve::new(from, to);
        for zoom in [0.25, 0.89, 2.] {
            let camera = Camera {
                zoom,
                adjusted: true,
                ..Camera::default()
            };
            let geometry = curve.project(camera);
            assert_position(geometry.points[0], camera.world_to_canvas(from));
            assert_position(*geometry.points.last().unwrap(), camera.world_to_canvas(to));
            for sample in 0..=100 {
                let fraction = sample as f32 / 100.;
                let inverse = 1. - fraction;
                let weights = [
                    inverse.powi(3),
                    3. * inverse.powi(2) * fraction,
                    3. * inverse * fraction.powi(2),
                    fraction.powi(3),
                ];
                let exact =
                    curve
                        .controls
                        .iter()
                        .zip(weights)
                        .fold((0., 0.), |sum, (position, weight)| {
                            (sum.0 + position.0 * weight, sum.1 + position.1 * weight)
                        });
                assert!(geometry.distance(camera.world_to_canvas(exact)) <= 0.21);
            }
            let path = geometry.stroke(1.6, (0., 0.)).unwrap();
            let length = geometry
                .points
                .windows(2)
                .map(|segment| (segment[1].0 - segment[0].0).hypot(segment[1].1 - segment[0].1))
                .sum::<f32>();
            assert!((triangle_area(&path) / length - 1.6).abs() < 0.04);
        }
    }
}

#[test]
fn degenerate_wire_is_finite_and_does_not_create_a_phantom_hit() {
    let geometry = WireCurve::new((10., 10.), (10., 10.)).project(Camera::default());
    assert_eq!(geometry.points, vec![(10., 10.)]);
    assert!(geometry.stroke(1.6, (0., 0.)).unwrap().vertices.is_empty());
    assert!(!geometry.distance((10., 10.)).is_finite());
}

#[test]
fn first_frame_fit_and_hits_use_the_same_camera_and_window_origin() {
    let frame = CanvasFrame::new(world(), Camera::default(), viewport());
    let node = &frame.nodes[0];
    let local = (
        node.card.origin.x + node.card.size.width / 2.,
        node.card.origin.y + 12.,
    );
    let position = (
        f32::from(frame.bounds.origin.x) + local.0,
        f32::from(frame.bounds.origin.y) + local.1,
    );
    assert_eq!(frame.hit_test(position), Some(HitTarget::Node("source")));
    let geometry = &frame.wires[0];
    let center = geometry.points[geometry.points.len() / 2];
    let window = (
        center.0 + f32::from(frame.bounds.origin.x),
        center.1 + f32::from(frame.bounds.origin.y),
    );
    assert_eq!(frame.hit_test(window), Some(HitTarget::Wire("edge")));
    assert_eq!(
        frame.hit_test((window.0, f32::from(frame.bounds.origin.y) - 1.)),
        None
    );
}

#[test]
fn wire_hits_keep_a_screen_pixel_tolerance_at_fractional_zoom() {
    for zoom in [0.25, 0.89, 2.] {
        let ((src, src_port), (dst, dst_port)) = id_fixture();
        let wire = CanvasWire {
            id: "wire".into(),
            source: "source".into(),
            destination: "sink".into(),
            src,
            dst,
            src_port,
            dst_port,
            from: (0., 0.),
            to: (200., 0.),
            tint: None,
        };
        let world = Arc::new(CanvasWorld::new(Vec::new(), vec![wire]));
        let frame = CanvasFrame::new(
            world,
            Camera {
                zoom,
                pan_x: 20.,
                pan_y: 100.,
                adjusted: true,
            },
            viewport(),
        );
        let center = frame.camera.world_to_canvas((100., 0.));
        let window = (
            center.0 + f32::from(frame.bounds.origin.x),
            center.1 + f32::from(frame.bounds.origin.y),
        );
        assert_eq!(
            frame.hit_test((window.0, window.1 + 5.9)),
            Some(HitTarget::Wire("wire"))
        );
        assert_eq!(frame.hit_test((window.0, window.1 + 6.1)), None);
    }
}

#[test]
fn overview_uses_camera_visible_world_and_stays_centered_inside_its_viewport() {
    for pan in [(-1400., 900.), (0., 0.), (700., -500.)] {
        let frame = CanvasFrame::new(
            world(),
            Camera {
                zoom: 0.89,
                pan_x: pan.0,
                pan_y: pan.1,
                adjusted: true,
            },
            viewport(),
        );
        let overview = frame.overview(size(148., 64.));
        let visible = frame.camera.visible_world(frame.viewport().size);
        let projected = overview.camera.project_rect(visible);
        assert_eq!(projected, overview.viewport);
        let content = frame.world.graph_bounds.union(&visible);
        let projected_content = overview.camera.project_rect(content);
        assert_close(
            projected_content.origin.x + projected_content.size.width / 2.,
            74.,
        );
        assert_close(
            projected_content.origin.y + projected_content.size.height / 2.,
            32.,
        );
        assert!(projected.origin.x >= 2.9 && projected.origin.y >= 2.9);
        assert!(projected.origin.x + projected.size.width <= 145.1);
        assert!(projected.origin.y + projected.size.height <= 61.1);
    }
}

#[test]
fn graph_bounds_include_reversed_wire_handle_excursions() {
    let ((src, src_port), (dst, dst_port)) = id_fixture();
    let wire = CanvasWire {
        id: "wire".into(),
        source: "source".into(),
        destination: "sink".into(),
        src,
        dst,
        src_port,
        dst_port,
        from: (500., 0.),
        to: (0., 100.),
        tint: None,
    };
    let world = CanvasWorld::new(Vec::new(), vec![wire]);
    assert!(world.graph_bounds.origin.x < -190.);
    assert!(world.graph_bounds.origin.x + world.graph_bounds.size.width > 690.);
}

#[test]
fn hit_testing_respects_node_z_order_and_clips_offscreen_cards() {
    let first = node("first", "Gain", "0 dB").at(-80., 30.);
    let second = node("second", "Balance", "0.00").at(-80., 30.);
    let world = Arc::new(CanvasWorld::new(vec![first, second], Vec::new()));
    let camera = Camera {
        adjusted: true,
        ..Camera::default()
    };
    let frame = CanvasFrame::new(world, camera, viewport());
    let origin = (
        f32::from(frame.bounds.origin.x),
        f32::from(frame.bounds.origin.y),
    );
    assert_eq!(
        frame.hit_test((origin.0 + 20., origin.1 + 50.)),
        Some(HitTarget::Node("second"))
    );
    assert_eq!(frame.hit_test((origin.0 - 20., origin.1 + 50.)), None);
}

#[test]
fn painted_wire_endpoints_match_projected_node_ports_after_drag() {
    let mut world = Arc::try_unwrap(world()).ok().unwrap();
    world.nodes[0].x += 73.5;
    world.nodes[0].y -= 39.;
    world.wires[0].from = NodeLayout::new(&world.nodes[0]).outputs[0];
    for zoom in [0.25, 0.89, 2.] {
        let frame = CanvasFrame::new(
            Arc::new(CanvasWorld::new(world.nodes.clone(), world.wires.clone())),
            Camera {
                zoom,
                adjusted: true,
                ..Camera::default()
            },
            viewport(),
        );
        assert_position(frame.wires[0].points[0], frame.nodes[0].outputs[0]);
        assert_position(
            *frame.wires[0].points.last().unwrap(),
            frame.nodes[1].inputs[0],
        );
    }
}

#[test]
fn fit_keeps_resolving_on_resize_until_camera_is_manually_adjusted() {
    let first = CanvasFrame::new(world(), Camera::default(), viewport());
    let smaller = Bounds {
        size: size(px(500.), px(350.)),
        ..viewport()
    };
    let resized = CanvasFrame::new(world(), first.camera, smaller);
    assert!(!resized.camera.adjusted);
    assert!(resized.camera.zoom < first.camera.zoom);
    let mut camera = resized.camera;
    camera.pan_by(30., -10.);
    let manual = CanvasFrame::new(world(), camera, viewport());
    assert_eq!(manual.camera, camera);
}

/// source -> gain -> pan with real identities and geometry, mirroring how
/// [`CanvasWorld::positioned`] projects a service snapshot, for connection
/// candidate tests.
struct ChainWorld {
    world: Arc<CanvasWorld>,
    source_out: super::PortTarget,
    gain_in: super::PortTarget,
    gain_out: super::PortTarget,
    pan_in: super::PortTarget,
    gain: moiren_core::graph::NodeId,
    pan: moiren_core::graph::NodeId,
}

fn chain_world() -> ChainWorld {
    use super::{CanvasPort, PortDirection, PortTarget};
    use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 2).unwrap();
    let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
    let pan = graph.create_node(NodeKind::Pan, 2).unwrap();
    let source_out = graph.get_node(source).unwrap().outputs()[0].id();
    let gain_in = graph.get_node(gain).unwrap().inputs()[0].id();
    let gain_out = graph.get_node(gain).unwrap().outputs()[0].id();
    let pan_in = graph.get_node(pan).unwrap().inputs()[0].id();
    graph
        .connect(source_out, gain_in, SendParams::default())
        .unwrap();
    graph
        .connect(gain_out, pan_in, SendParams::default())
        .unwrap();
    let mut nodes = Vec::new();
    for (id, at) in [
        (source, (-320., 40.)),
        (gain, (0., 40.)),
        (pan, (320., 40.)),
    ] {
        let logical = graph.get_node(id).unwrap();
        let mut card = node(&format!("{id:?}"), "n", "d")
            .at(at.0, at.1)
            .ports(!logical.inputs().is_empty(), !logical.outputs().is_empty());
        card.node_id = Some(id);
        card.input_ports = logical
            .inputs()
            .iter()
            .map(|port| CanvasPort {
                id: port.id(),
                kind: port.kind(),
                mark: crate::ui::ports::InputMark::Main,
                channels: port.channels(),
                connected_channels: None,
            })
            .collect();
        card.output_ports = logical
            .outputs()
            .iter()
            .map(|port| CanvasPort {
                id: port.id(),
                kind: port.kind(),
                mark: crate::ui::ports::InputMark::Main,
                channels: port.channels(),
                connected_channels: None,
            })
            .collect();
        card.output_count = card.output_ports.len();
        nodes.push(card);
    }
    let wires = graph
        .edges()
        .iter()
        .map(|edge| {
            let a = nodes
                .iter()
                .find(|n| n.node_id == Some(edge.src()))
                .unwrap();
            let b = nodes
                .iter()
                .find(|n| n.node_id == Some(edge.dst()))
                .unwrap();
            CanvasWire {
                id: format!("{:?}", edge.id()),
                source: a.id.clone(),
                destination: b.id.clone(),
                src: edge.src(),
                dst: edge.dst(),
                src_port: edge.src_port(),
                dst_port: edge.dst_port(),
                from: NodeLayout::new(a).outputs[0],
                to: NodeLayout::new(b).inputs[0],
                tint: None,
            }
        })
        .collect();
    ChainWorld {
        world: Arc::new(CanvasWorld::new(nodes, wires)),
        source_out: PortTarget {
            id: source_out,
            direction: PortDirection::Output,
        },
        gain_in: PortTarget {
            id: gain_in,
            direction: PortDirection::Input,
        },
        gain_out: PortTarget {
            id: gain_out,
            direction: PortDirection::Output,
        },
        pan_in: PortTarget {
            id: pan_in,
            direction: PortDirection::Input,
        },
        gain,
        pan,
    }
}

#[test]
fn would_cycle_mirrors_the_core_chain_rule() {
    let chain = chain_world();
    // pan -> gain closes the loop over the existing gain -> pan; the
    // forward direction is that edge itself.
    assert!(chain.world.would_cycle(chain.pan, chain.gain));
    assert!(!chain.world.would_cycle(chain.gain, chain.pan));
}

#[test]
fn resolve_candidate_covers_displacement_cycles_and_directions() {
    use super::CandidateStatus;
    let chain = chain_world();
    let gain = chain.gain;
    let pan = chain.pan;
    // Occupied input: displaces whichever end was dragged.
    assert_eq!(
        chain
            .world
            .resolve_candidate(chain.source_out, chain.pan_in, pan, false)
            .status,
        CandidateStatus::Displacing
    );
    assert_eq!(
        chain
            .world
            .resolve_candidate(chain.pan_in, chain.source_out, gain, false)
            .status,
        CandidateStatus::Displacing
    );
    // pan's output back into gain closes pan -> gain -> pan.
    assert_eq!(
        chain
            .world
            .resolve_candidate(chain.gain_out, chain.gain_in, gain, false)
            .status,
        CandidateStatus::Cycles
    );
    // Same-direction drops are incompatible, not connectable.
    assert_eq!(
        chain
            .world
            .resolve_candidate(chain.source_out, chain.gain_out, gain, false)
            .status,
        CandidateStatus::Incompatible
    );
    // A free compatible input connects cleanly: disconnect gain -> pan
    // first, then pan's input is free.
    let world = Arc::new(CanvasWorld::new(
        chain.world.nodes.clone(),
        chain
            .world
            .wires
            .iter()
            .filter(|wire| wire.dst != pan)
            .cloned()
            .collect(),
    ));
    assert_eq!(
        world
            .resolve_candidate(chain.source_out, chain.pan_in, pan, false)
            .status,
        CandidateStatus::Valid
    );
}

#[test]
fn connection_candidate_resolves_body_drops_to_the_nearest_input() {
    let chain = chain_world();
    let world = Arc::new(CanvasWorld::new(chain.world.nodes.clone(), Vec::new()));
    let frame = CanvasFrame::new(
        world,
        Camera {
            adjusted: true,
            ..Default::default()
        },
        Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1200.), px(600.)),
        },
    );
    // Release at the gain card's center: no port within 8 px, so the body
    // resolves to the single compatible input.
    let gain_card = frame.nodes[1].card;
    let center = (
        gain_card.origin.x + gain_card.size.width / 2.,
        gain_card.origin.y + gain_card.size.height / 2.,
    );
    let candidate = frame
        .connection_candidate(center, chain.source_out)
        .unwrap();
    assert!(candidate.from_body);
    assert_eq!(candidate.target, ConnectionTarget::Port(chain.gain_in));
    // A release over the source card (no inputs) resolves nothing.
    let source_card = frame.nodes[0].card;
    let source_center = (
        source_card.origin.x + source_card.size.width / 2.,
        source_card.origin.y + source_card.size.height / 2.,
    );
    assert!(
        frame
            .connection_candidate(source_center, chain.source_out)
            .is_none()
    );
}

/// The spectrum analyzer is the one card that is not a strip: a wide 4:3
/// card as tall as a strip is wide, its meter running vertically down the
/// right edge, and the plot keeping clear of both meter channels.
#[test]
fn spectrum_card_is_four_by_three_with_a_vertical_meter_and_a_clear_plot() {
    let mut card = node("spectrum", "Spectrum analyzer", "FFT 1024 · hop 512");
    card.spectrum = true;
    card.body_height = theme::card::SPECTRUM_BODY_H;
    card.input_count = 1;
    card.output_count = 1;
    card.x = 120.;
    card.y = -40.;
    assert_close(card.width(), theme::card::SPECTRUM_W);
    assert_close(card.height(), theme::NODE_WIDTH);
    assert_close(card.width() / card.height(), 4. / 3.);
    // A strip of the same kind of body stays strip-wide.
    assert_close(node("gain", "Gain", "L/R").width(), theme::NODE_WIDTH);
    let layout = NodeLayout::new(&card);
    assert_close(layout.card.size.width, theme::card::SPECTRUM_W);
    // The output port rides the wide card's right edge.
    assert_close(layout.outputs[0].0, card.x + theme::card::SPECTRUM_W);
    let plot = layout.spectrum.expect("the analyzer lays out a plot");
    assert!(layout.curve.is_none(), "a plot is not a curve thumbnail");
    let meter = layout.meter;
    assert_close(plot.origin.x, layout.body.origin.x);
    assert_close(plot.origin.y, layout.body.origin.y);
    assert_close(plot.size.height, theme::card::SPECTRUM_BODY_H);
    assert!(
        plot.origin.x + plot.size.width < meter.origin.x,
        "the plot stops short of the second meter channel"
    );
    assert_close(meter.size.height, plot.size.height);
    // The plot projects with the rest of the card.
    let camera = Camera {
        pan_x: 10.,
        pan_y: 20.,
        zoom: 0.5,
        adjusted: true,
    };
    let projected = layout.project(camera);
    let plot = projected.spectrum.expect("projected plot");
    assert_close(plot.size.height, theme::card::SPECTRUM_BODY_H * 0.5);
    assert_close(plot.origin.x, camera.project_rect(layout.body).origin.x);
}

#[test]
fn badge_hits_on_a_faulted_card_and_falls_through_to_the_card_without_one() {
    // Faulted: the badge rect resolves to HitTarget::Badge ahead of the
    // card check, so the popover anchor hangs off the same rect.
    let mut source = node("source", "Input", "Device")
        .at(-200., 40.)
        .ports(false, true);
    source.faulted = true;
    source.faults.push(super::CardFault {
        cause: "cause".into(),
        hint: None,
    });
    let world = Arc::new(CanvasWorld::new(vec![source], Vec::new()));
    let frame = CanvasFrame::new(world, Camera::default(), viewport());
    let badge = frame.nodes[0].badge;
    let position = (
        f32::from(frame.bounds.origin.x) + badge.origin.x + badge.size.width / 2.,
        f32::from(frame.bounds.origin.y) + badge.origin.y + badge.size.height / 2.,
    );
    assert_eq!(
        frame.hit_test(position),
        Some(HitTarget::Badge { node: "source" })
    );

    // Not faulted: no badge is painted, so the same rect falls through to
    // the card — gate and paint stay in agreement.
    let plain = node("sink", "Output", "Device")
        .at(-200., 40.)
        .ports(false, true);
    let world = Arc::new(CanvasWorld::new(vec![plain], Vec::new()));
    let frame = CanvasFrame::new(world, Camera::default(), viewport());
    let badge = frame.nodes[0].badge;
    let position = (
        f32::from(frame.bounds.origin.x) + badge.origin.x + badge.size.width / 2.,
        f32::from(frame.bounds.origin.y) + badge.origin.y + badge.size.height / 2.,
    );
    assert_eq!(frame.hit_test(position), Some(HitTarget::Node("sink")));
}

/// The hot layer paints a dragged card from its cached layout shifted by the
/// drag offset. Projection is affine, so the shifted layout must equal the
/// projection of the node at its moved world position — this is the
/// zero-visual-change guarantee for the drag paint (audit A-1). The fixture
/// carries every layout-bearing body kind so a field added to `NodeLayout`
/// and missed by `translated` fails here.
#[test]
fn translated_layout_matches_the_projection_of_the_moved_node() {
    // A knob card and a binding-chip card cover every layout-bearing body
    // kind, with ports; the fixture mirrors what `CanvasWorld::positioned`
    // builds for a gain and a sink.
    let mut gain = node("gain", "Gain", "L/R").at(40., 60.).ports(true, true);
    gain.knobs.push(super::CardKnob {
        control: super::KnobControl::GainLevel,
        label: "Gain".into(),
        value_text: "0.0 dB".into(),
        position: 0.5,
        origin: 0.,
    });
    gain.body_height = theme::card::KNOB_BODY_H;
    let mut sink = node("sink", "Output", "Device")
        .at(480., 90.)
        .ports(true, false);
    sink.binding = Some(super::BindingChip {
        label: "Speakers".into(),
        icon: "volume",
        unbound: false,
    });
    sink.body_height = theme::card::CHIP_BODY_H;
    let world = Arc::new(CanvasWorld::new(vec![gain, sink], Vec::new()));
    let camera = Camera {
        pan_x: 30.,
        pan_y: 70.,
        zoom: 0.8,
        adjusted: true,
    };
    let (dx, dy) = (23., -17.);
    for node in &world.nodes {
        let moved = {
            let mut moved = node.clone();
            // The shift runs in canvas space; the moved node carries the
            // same offset divided back into world units.
            moved.x += dx / camera.zoom;
            moved.y += dy / camera.zoom;
            NodeLayout::new(&moved).project(camera)
        };
        let shifted = NodeLayout::new(node).project(camera).translated(dx, dy);
        let close = |a: Bounds<f32>, b: Bounds<f32>| {
            assert_close(a.origin.x, b.origin.x);
            assert_close(a.origin.y, b.origin.y);
            assert_close(a.size.width, b.size.width);
            assert_close(a.size.height, b.size.height);
        };
        close(shifted.card, moved.card);
        close(shifted.header, moved.header);
        close(shifted.icon, moved.icon);
        close(shifted.badge, moved.badge);
        close(shifted.expand, moved.expand);
        close(shifted.body, moved.body);
        close(shifted.title.bounds, moved.title.bounds);
        assert_close(shifted.title.font_size, moved.title.font_size);
        close(shifted.detail.bounds, moved.detail.bounds);
        close(shifted.meter, moved.meter);
        close(
            shifted.reduction.unwrap_or(shifted.meter),
            moved.reduction.unwrap_or(moved.meter),
        );
        assert_eq!(shifted.knobs.len(), moved.knobs.len(), "knobs");
        for (shifted, moved) in shifted.knobs.iter().zip(&moved.knobs) {
            close(shifted.dial, moved.dial);
            close(shifted.label.bounds, moved.label.bounds);
            close(shifted.value.bounds, moved.value.bounds);
        }
        match (&shifted.chip, &moved.chip) {
            (Some(a), Some(b)) => {
                close(a.bounds, b.bounds);
                close(a.icon, b.icon);
                close(a.label.bounds, b.label.bounds);
                close(a.chevron, b.chevron);
            }
            (None, None) => {}
            _ => panic!("chip presence changed"),
        }
        assert_eq!(shifted.inputs.len(), moved.inputs.len(), "input anchors");
        for (shifted, moved) in shifted.inputs.iter().zip(&moved.inputs) {
            assert_position(*shifted, *moved);
        }
        assert_eq!(shifted.outputs.len(), moved.outputs.len());
        for (&shifted, &moved) in shifted.outputs.iter().zip(&moved.outputs) {
            assert_position(shifted, moved);
        }
        close(
            shifted.matrix.unwrap_or(shifted.body),
            moved.matrix.unwrap_or(moved.body),
        );
        close(
            shifted.curve.unwrap_or(shifted.body),
            moved.curve.unwrap_or(moved.body),
        );
        assert_close(shifted.scale, moved.scale);
    }
}

#[test]
fn recorder_strip_lays_out_status_clocks_and_transport_slots() {
    let mut recorder = node("rec", "Recorder", "48kHz L/R").at(32., 80.);
    recorder.recording = Some(super::CardRecording {
        phase: Some(crate::service::RecordingPhase::Recording),
    });
    let layout = NodeLayout::new(&recorder);
    let strip = layout.recording.as_ref().expect("recorder card strip");
    let left = layout.body.left();
    let inner = layout.body.size.width;
    let body_top = 80. + theme::card::BODY_TOP;
    // The status line leads with the dot; the phase word and the live clock
    // share it.
    assert_eq!(
        strip.dot.origin,
        point(left, body_top + 4.),
        "the dot hangs on the status line"
    );
    assert_eq!(
        strip.dot.size,
        size(theme::card::REC_DOT, theme::card::REC_DOT)
    );
    assert_eq!(
        strip.status.bounds.origin,
        point(left + 16., body_top + 2.),
        "the phase word follows the dot"
    );
    assert_close(strip.status.font_size, theme::card::REC_STATUS_SIZE);
    assert_eq!(
        strip.duration.bounds.origin,
        point(left + 106., body_top),
        "the clock closes the status line"
    );
    assert_close(strip.duration.font_size, theme::card::REC_CLOCK_SIZE);
    assert_close(
        strip.duration.bounds.origin.x + strip.duration.bounds.size.width,
        left + inner,
    );
    let remaining_y = body_top + theme::card::REC_ROW_REMAINING;
    assert_eq!(
        strip.remaining_label.bounds.origin,
        point(left, remaining_y)
    );
    assert_eq!(
        strip.remaining.bounds.origin,
        point(left + 106., remaining_y)
    );
    assert_eq!(
        strip.remaining.bounds.right(),
        strip.duration.bounds.right()
    );
    assert!(strip.remaining.bounds.bottom() <= strip.bar.top());
    // Three side-by-side transport slots, one stride apart, inset in their
    // bar container on the transport row.
    let stride = theme::card::REC_BTN + theme::card::REC_BTN_GAP;
    assert_eq!(
        strip.record.origin,
        point(
            left + theme::card::REC_BAR_INSET,
            body_top + theme::card::REC_ROW_TRANSPORT + theme::card::REC_BAR_INSET,
        ),
        "the record slot opens the transport bar"
    );
    assert_close(strip.pause.origin.x - strip.record.origin.x, stride);
    assert_close(strip.stop.origin.x - strip.pause.origin.x, stride);
    for slot in [strip.record, strip.pause, strip.stop] {
        assert_eq!(slot.size, size(theme::card::REC_BTN, theme::card::REC_BTN));
    }
    // The bar container wraps the slots: the record slot sits exactly one
    // bar inset inside the container's top-left corner and the stop slot
    // one inset inside its bottom-right corner, so the container's stroke
    // ring never crosses a slot's fill.
    let inset = theme::card::REC_BAR_INSET;
    assert_eq!(
        strip.bar.origin,
        point(strip.record.origin.x - inset, strip.record.origin.y - inset),
        "the container opens one inset before the record slot"
    );
    assert_eq!(
        strip.bar.size,
        size(theme::card::REC_TRANSPORT_W, theme::card::REC_TRANSPORT_H)
    );
    for slot in [strip.record, strip.pause, strip.stop] {
        assert_eq!(
            slot.origin.y,
            strip.bar.origin.y + inset,
            "every slot clears the container's top stroke"
        );
    }
    assert_eq!(
        strip.stop.origin.x + strip.stop.size.width + inset,
        strip.bar.origin.x + strip.bar.size.width,
        "the container closes one inset after the stop slot"
    );
    assert_eq!(
        strip.record.size.height + 2. * inset,
        strip.bar.size.height,
        "the container's stroke ring stays outside every slot fill"
    );
    assert!(
        inset >= theme::HAIRLINE_W,
        "the hairline stroke paints inside the container bounds, so the slot inset must keep it off the slot fills"
    );
}

/// The transport bar keeps its shape in every phase: the container and the
/// three slot rects always exist at the same offsets, so no phase can
/// collapse or move the row.
#[test]
fn transport_slots_hold_their_geometry_in_every_phase() {
    use crate::service::RecordingPhase;

    let strip_for = |phase| {
        let mut recorder = node("rec", "Recorder", "48kHz L/R").at(32., 80.);
        recorder.recording = Some(super::CardRecording { phase });
        let layout = NodeLayout::new(&recorder);
        layout.recording.expect("recorder card strip").clone()
    };
    let idle = strip_for(None);
    for phase in [
        Some(RecordingPhase::Recording),
        Some(RecordingPhase::Paused),
        Some(RecordingPhase::Rebinding),
        Some(RecordingPhase::Stopping),
        Some(RecordingPhase::Finished),
        Some(RecordingPhase::Failed),
    ] {
        let strip = strip_for(phase);
        assert_eq!(strip.bar, idle.bar);
        assert_eq!(strip.record, idle.record);
        assert_eq!(strip.pause, idle.pause);
        assert_eq!(strip.stop, idle.stop);
    }
}

/// All three slots keep a filled face and distinguish enabled actions.
#[test]
fn transport_slots_paint_as_real_buttons_in_every_phase() {
    use super::RecordAction;
    use crate::service::RecordingPhase;
    use crate::ui::pages::graph::graph_canvas_view::transport_look;

    let phases = [
        None,
        Some(RecordingPhase::Recording),
        Some(RecordingPhase::Paused),
        Some(RecordingPhase::Rebinding),
        Some(RecordingPhase::Stopping),
        Some(RecordingPhase::Finished),
        Some(RecordingPhase::Failed),
    ];

    for phase in phases {
        let look = transport_look(RecordAction::Record, phase);
        let enabled = RecordAction::Record.available(phase).is_some();
        assert_eq!(
            look.background,
            if enabled {
                theme::status::DANGER_WASH
            } else {
                theme::surface::RAISED
            }
        );
        assert_eq!(
            look.glyph_color,
            if enabled {
                theme::status::DANGER
            } else {
                theme::fg::SECONDARY
            }
        );
        assert_eq!(look.glyph, "player-record");
    }

    // The pause slot: ⏸ while running, ▶ while held, and its own ⏸ glyph
    // dimmed wherever the phase takes the affordance away — still a solid
    // raised face either way.
    for phase in phases {
        let look = transport_look(RecordAction::Pause, phase);
        let expected_glyph = match phase {
            Some(RecordingPhase::Paused) => "player-play",
            _ => "player-pause",
        };
        assert_eq!(look.glyph, expected_glyph, "pause glyph for {phase:?}");
        assert_eq!(
            look.background,
            theme::surface::RAISED,
            "pause face for {phase:?}"
        );
        assert_ne!(
            look.background,
            theme::surface::TRANSPARENT,
            "the pause slot must never paint hollow, for {phase:?}"
        );
        let enabled = RecordAction::Pause.available(phase).is_some();
        assert_eq!(
            look.glyph_color,
            if enabled {
                theme::fg::PRIMARY
            } else {
                theme::fg::SECONDARY
            },
            "pause glyph strength for {phase:?}"
        );
    }

    // The stop slot: full strength while a session is live, dimmed
    // otherwise, on the same solid raised face.
    for phase in phases {
        let look = transport_look(RecordAction::Stop, phase);
        assert_eq!(look.glyph, "player-stop", "stop glyph for {phase:?}");
        assert_eq!(
            look.background,
            theme::surface::RAISED,
            "stop face for {phase:?}"
        );
        assert_ne!(
            look.background,
            theme::surface::TRANSPARENT,
            "the stop slot must never paint hollow, for {phase:?}"
        );
        let enabled = RecordAction::Stop.available(phase).is_some();
        assert_eq!(
            look.glyph_color,
            if enabled {
                theme::fg::PRIMARY
            } else {
                theme::fg::SECONDARY
            },
            "stop glyph strength for {phase:?}"
        );
    }
}

#[test]
fn recorder_clock_distinguishes_unknown_from_zero_and_keeps_long_elapsed_times() {
    use crate::ui::presentation::recording_clock_text;

    assert_eq!(recording_clock_text(None), "\u{2014}");
    assert_eq!(recording_clock_text(Some(0)), "00:00:00");
    assert_eq!(recording_clock_text(Some(360_061)), "100:01:01");
}

#[test]
fn transport_hits_follow_the_phase_availability() {
    use super::RecordAction;
    use crate::service::RecordingPhase;

    /// The frame plus the window-space centers of the three transport slots.
    type SlotCenters = (CanvasFrame, (f32, f32), (f32, f32), (f32, f32));

    fn frame_with(phase: Option<RecordingPhase>) -> SlotCenters {
        let mut recorder = node("rec", "Recorder", "48kHz L/R").at(32., 80.);
        recorder.recording = Some(super::CardRecording { phase });
        let frame = CanvasFrame::new(
            Arc::new(CanvasWorld::new(vec![recorder], Vec::new())),
            Camera::default(),
            viewport(),
        );
        let strip = frame.nodes[0].recording.clone().expect("strip");
        let (record, pause, stop) = {
            let center = |bounds: Bounds<f32>| {
                (
                    f32::from(frame.bounds.origin.x) + bounds.origin.x + bounds.size.width / 2.,
                    f32::from(frame.bounds.origin.y) + bounds.origin.y + bounds.size.height / 2.,
                )
            };
            (
                center(strip.record),
                center(strip.pause),
                center(strip.stop),
            )
        };
        (frame, record, pause, stop)
    }

    // Idle: only the record affordance exists.
    let (frame, record, pause, stop) = frame_with(None);
    assert_eq!(
        frame.hit_test(record),
        Some(HitTarget::CardAction {
            node: "rec",
            action: RecordAction::Record,
        })
    );
    assert_eq!(frame.hit_test(pause), Some(HitTarget::Node("rec")));
    assert_eq!(frame.hit_test(stop), Some(HitTarget::Node("rec")));

    // Running: pause and stop; the record slot goes dark.
    let (frame, record, pause, stop) = frame_with(Some(RecordingPhase::Recording));
    assert_eq!(frame.hit_test(record), Some(HitTarget::Node("rec")));
    assert_eq!(
        frame.hit_test(pause),
        Some(HitTarget::CardAction {
            node: "rec",
            action: RecordAction::Pause,
        })
    );
    assert_eq!(
        frame.hit_test(stop),
        Some(HitTarget::CardAction {
            node: "rec",
            action: RecordAction::Stop,
        })
    );

    // Paused: the pause slot flips to resume.
    let (frame, _, pause, _) = frame_with(Some(RecordingPhase::Paused));
    assert_eq!(
        frame.hit_test(pause),
        Some(HitTarget::CardAction {
            node: "rec",
            action: RecordAction::Resume,
        })
    );

    // Stopping: nothing is offered; every slot falls through to the card.
    let (frame, record, pause, stop) = frame_with(Some(RecordingPhase::Stopping));
    assert_eq!(frame.hit_test(record), Some(HitTarget::Node("rec")));
    assert_eq!(frame.hit_test(pause), Some(HitTarget::Node("rec")));
    assert_eq!(frame.hit_test(stop), Some(HitTarget::Node("rec")));

    // Terminal: record returns for a fresh file.
    let (frame, record, _, _) = frame_with(Some(RecordingPhase::Finished));
    assert_eq!(
        frame.hit_test(record),
        Some(HitTarget::CardAction {
            node: "rec",
            action: RecordAction::Record,
        })
    );
}

/// Real identities for the sidechain port tests: the default session
/// (source -> gain -> pan -> sink) plus one unbound Plugin node, published
/// as a service snapshot before any sidechain port exists —
/// [`sync_sidechains`] declares them, keeping every id here stable.
struct SidechainIds {
    plugin: moiren_core::graph::NodeId,
    plugin_main_in: moiren_core::graph::PortId,
    plugin_out: moiren_core::graph::PortId,
    source_out: moiren_core::graph::PortId,
    gain: moiren_core::graph::NodeId,
    gain_in: moiren_core::graph::PortId,
    gain_out: moiren_core::graph::PortId,
    pan: moiren_core::graph::NodeId,
    pan_out: moiren_core::graph::PortId,
}

fn sidechain_fixture() -> (crate::service::AppSnapshot, SidechainIds) {
    sidechain_fixture_with(|_| {})
}

/// [`sidechain_fixture`] on a service the caller extends first. A node
/// has to be created through the service: a raw `create_node` on the
/// published snapshot's graph leaves it without a service node state,
/// and the canvas projection stops on the first node without one.
fn sidechain_fixture_with(
    extend: impl FnOnce(&mut crate::service::ServiceGraph),
) -> (crate::service::AppSnapshot, SidechainIds) {
    use crate::service::{GraphEdit, ServiceContext, ServiceGraph};
    use moiren_core::graph::NodeKind;

    let mut service = ServiceGraph::default();
    for kind in [NodeKind::Gain, NodeKind::Pan, NodeKind::Plugin] {
        service
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .unwrap();
    }
    let snapshot = service.snapshot();
    let id_of = |kind| {
        snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id()
    };
    let source = id_of(NodeKind::Source);
    let gain = id_of(NodeKind::Gain);
    let pan = id_of(NodeKind::Pan);
    let plugin = id_of(NodeKind::Plugin);
    let source_out = snapshot.graph.get_node(source).unwrap().outputs()[0].id();
    let gain_in = snapshot.graph.get_node(gain).unwrap().inputs()[0].id();
    let gain_out = snapshot.graph.get_node(gain).unwrap().outputs()[0].id();
    let pan_in = snapshot.graph.get_node(pan).unwrap().inputs()[0].id();
    let pan_out = snapshot.graph.get_node(pan).unwrap().outputs()[0].id();
    let plugin_main_in = snapshot.graph.get_node(plugin).unwrap().inputs()[0].id();
    let plugin_out = snapshot.graph.get_node(plugin).unwrap().outputs()[0].id();
    service
        .edit(GraphEdit::Connect {
            source: source_out,
            destination: gain_in,
        })
        .unwrap();
    service
        .edit(GraphEdit::Connect {
            source: gain_out,
            destination: pan_in,
        })
        .unwrap();
    extend(&mut service);
    let ids = SidechainIds {
        plugin,
        plugin_main_in,
        plugin_out,
        source_out,
        gain,
        gain_in,
        gain_out,
        pan,
        pan_out,
    };
    let mut context = ServiceContext::default();
    context.graph = service;
    (crate::service::snapshot(&context), ids)
}

/// [`sidechain_fixture`] plus a mono gain node: a 1-channel source next to
/// the session's 2-channel nodes. It comes from the service like every
/// node the canvas projects; ids are opaque, so it is told apart by its
/// width — the session's own gain carries two channels.
fn sidechain_fixture_with_mono() -> (
    crate::service::AppSnapshot,
    SidechainIds,
    moiren_core::graph::NodeId,
) {
    use crate::service::GraphEdit;
    use moiren_core::graph::NodeKind;

    let (snapshot, ids) = sidechain_fixture_with(|service| {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Gain,
                channels: 1,
            })
            .unwrap();
    });
    let mono = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Gain && node.channels() == 1)
        .map(|node| node.id())
        .expect("the service created the mono gain");
    (snapshot, ids, mono)
}

/// Declares the plugin's two sidechain inputs on the snapshot (the main
/// port keeps its id) and returns the first sidechain port id.
fn sync_sidechains(
    snapshot: &mut crate::service::AppSnapshot,
    plugin: moiren_core::graph::NodeId,
) -> moiren_core::graph::PortId {
    let candidate = Arc::make_mut(&mut snapshot.graph);
    candidate
        .graph
        .sync_plugin_ports(plugin, 2, &[2, 1])
        .unwrap();
    candidate.graph.get_node(plugin).unwrap().inputs()[1].id()
}

/// The plugin card must not share the source card's default slot (both are
/// roots of the graph, so the fallback layout stacks them); every hit and
/// drop test pins it lower on its own.
fn sidechain_positions(
    ids: &SidechainIds,
) -> std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)> {
    [(ids.plugin, (32., 420.))].into()
}

#[test]
fn plugin_sidechain_inputs_are_canvas_inputs() {
    let (mut snapshot, ids) = sidechain_fixture();
    let positions = sidechain_positions(&ids);
    let before = CanvasWorld::positioned(&snapshot, &positions, &Default::default());
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    let after = CanvasWorld::positioned(&snapshot, &positions, &Default::default());
    // An index, not a reference: a closure cannot return a reference tied
    // to one of its arguments.
    let card_index = |world: &CanvasWorld| {
        world
            .nodes
            .iter()
            .position(|card| card.node_id == Some(ids.plugin))
            .unwrap()
    };
    let after_card = &after.nodes[card_index(&after)];
    let logical = snapshot.graph.graph.get_node(ids.plugin).unwrap();
    // The fixture declares two sidechains: main input plus both.
    assert_eq!(after_card.input_count, 3);
    assert_eq!(after_card.input_ports.len(), 3);
    assert_eq!(
        after_card.input_ports[0].kind,
        moiren_core::graph::PortKind::Main
    );
    assert_eq!(
        after_card.input_ports[1].kind,
        moiren_core::graph::PortKind::Sidechain
    );
    assert_eq!(
        after_card.input_ports[2].kind,
        moiren_core::graph::PortKind::Sidechain
    );
    assert_eq!(after_card.input_ports[0].id, logical.inputs()[0].id());
    assert_eq!(after_card.input_ports[1].id, sidechain);
    assert_eq!(
        NodeLayout::new(after_card).inputs.len(),
        3,
        "anchors follow the full count"
    );
    // Unwired sidechains carry no connected width yet.
    assert_eq!(after_card.input_ports[1].connected_channels, None);
    // The guard is off: declaring the sidechain now grows the card, its
    // port rail included.
    let before_card = &before.nodes[card_index(&before)];
    assert_eq!(before_card.input_count, 1);
    assert!(
        after_card.height() > before_card.height(),
        "the extra input extends the card"
    );
    // The fixture's plugin carries no assignment and the snapshot library
    // is empty: nothing declares these extras a sidechain, so they read
    // `AUX` (design 27 R-8) even though their kind is `Sidechain`.
    assert_eq!(
        after_card.input_ports[1].mark,
        crate::ui::ports::InputMark::Aux
    );
    assert_eq!(after_card.input_ports[1].hint_text(), "AUX");
}

#[test]
fn a_bound_plugin_marks_its_extra_inputs_by_the_reported_bus_role() {
    use crate::service::test_support::plugin_with_roles;
    use moiren_core::graph::NodeKind;
    use moiren_core::graph::SendParams;

    let (context, plugin) = plugin_with_roles(&[
        moiren_plugins::spec::PluginBusRole::Sidechain,
        moiren_plugins::spec::PluginBusRole::Aux,
    ]);
    let mut snapshot = crate::service::snapshot(&context);
    let world = CanvasWorld::positioned(&snapshot, &Default::default(), &Default::default());
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .unwrap();
    // The declared order drives both the marks and the hints: the main
    // input reads its width, the declared sidechain reads `SC`, and the
    // unconfirmed aux bus reads `AUX` while unwired.
    assert_eq!(card.input_ports.len(), 3);
    assert_eq!(card.input_ports[0].mark, crate::ui::ports::InputMark::Main);
    assert_eq!(
        card.input_ports[1].mark,
        crate::ui::ports::InputMark::Sidechain
    );
    assert_eq!(card.input_ports[2].mark, crate::ui::ports::InputMark::Aux);
    assert_eq!(card.input_ports[0].hint_text(), "2ch");
    assert_eq!(card.input_ports[1].hint_text(), "SC");
    assert_eq!(card.input_ports[2].hint_text(), "AUX");
    // Wiring the session source (2ch) into both extras: each hint then
    // reports the plugged width under its own term.
    let source_out = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source)
        .unwrap()
        .outputs()[0]
        .id();
    let sidechain_in = card.input_ports[1].id;
    let aux_in = card.input_ports[2].id;
    {
        let candidate = Arc::make_mut(&mut snapshot.graph);
        candidate
            .graph
            .connect(source_out, sidechain_in, SendParams::default())
            .unwrap();
        candidate
            .graph
            .connect(source_out, aux_in, SendParams::default())
            .unwrap();
    }
    let world = CanvasWorld::positioned(&snapshot, &Default::default(), &Default::default());
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .unwrap();
    assert_eq!(card.input_ports[2].hint_text(), "AUX · 2ch");
    assert_eq!(card.input_ports[1].hint_text(), "SC · 2ch");
    // The hint box has room for the longest text a sidechain-kind port
    // reads as (ten mono cells at the hint size): no truncation drops the
    // term or the width.
    let hint_width = NodeLayout::new(card).input_hints[2].bounds.size.width;
    assert!(
        hint_width >= 60.,
        "the hint box must fit `AUX · 16ch`, got {hint_width}"
    );
}

#[test]
fn a_builtin_sidechain_input_is_declared_by_its_port_layout() {
    use crate::service::GraphEdit;
    use moiren_core::graph::NodeKind;

    let (snapshot, _ids) = sidechain_fixture_with(|service| {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Compressor,
                channels: 2,
            })
            .unwrap();
    });
    let compressor = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Compressor)
        .unwrap()
        .id();
    let world = CanvasWorld::positioned(&snapshot, &Default::default(), &Default::default());
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(compressor))
        .unwrap();
    // No bus table involved: the builtin layout itself declares the second
    // input a sidechain, so the card presents it as `SC`.
    assert_eq!(card.input_ports.len(), 2);
    assert_eq!(card.input_ports[0].hint_text(), "2ch");
    assert_eq!(
        card.input_ports[1].mark,
        crate::ui::ports::InputMark::Sidechain
    );
    assert_eq!(card.input_ports[1].hint_text(), "SC");
}

#[test]
fn sidechain_edges_paint_wires() {
    use moiren_core::graph::SendParams;

    let (mut snapshot, ids) = sidechain_fixture();
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    {
        let candidate = Arc::make_mut(&mut snapshot.graph);
        candidate
            .graph
            .connect(ids.source_out, ids.plugin_main_in, SendParams::default())
            .unwrap();
        candidate
            .graph
            .connect(ids.source_out, sidechain, SendParams::default())
            .unwrap();
    }
    let world = CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    let plugin_card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(ids.plugin))
        .unwrap();
    let layout = NodeLayout::new(plugin_card);
    let main_wire = world
        .wires
        .iter()
        .find(|wire| wire.dst_port == ids.plugin_main_in)
        .expect("the main-input edge paints a wire");
    assert_eq!(main_wire.dst, ids.plugin);
    assert_eq!(main_wire.to, layout.inputs[0]);
    // The sidechain edge paints its own wire onto the second anchor.
    let sidechain_wire = world
        .wires
        .iter()
        .find(|wire| wire.dst_port == sidechain)
        .expect("the sidechain edge paints a wire");
    assert_eq!(sidechain_wire.dst, ids.plugin);
    assert_eq!(sidechain_wire.to, layout.inputs[1]);
    assert_eq!(sidechain_wire.src_port, ids.source_out);
    // The port reports the wired source width for its hint, not its
    // declared nominal.
    assert_eq!(plugin_card.input_ports[1].connected_channels, Some(2));
    // Dropping the wire returns the port to its unwired state.
    {
        let candidate = Arc::make_mut(&mut snapshot.graph);
        let edge = candidate
            .graph
            .edges()
            .iter()
            .find(|edge| edge.dst_port() == sidechain)
            .map(|edge| edge.id())
            .expect("the sidechain edge exists");
        candidate.graph.disconnect(edge).unwrap();
    }
    let unwired =
        CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    let plugin_card = unwired
        .nodes
        .iter()
        .find(|card| card.node_id == Some(ids.plugin))
        .unwrap();
    assert!(
        unwired.wires.iter().all(|wire| wire.dst_port != sidechain),
        "no wire survives the disconnect"
    );
    assert_eq!(plugin_card.input_ports[1].connected_channels, None);
}

#[test]
fn sidechain_wires_close_cycles() {
    use super::{CandidateStatus, PortDirection, PortTarget};
    use moiren_core::graph::SendParams;

    let (mut snapshot, ids) = sidechain_fixture();
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    Arc::make_mut(&mut snapshot.graph)
        .graph
        .connect(ids.pan_out, sidechain, SendParams::default())
        .unwrap();
    let world = CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    // The sidechain edge paints like any other wire.
    let wire = world
        .wires
        .iter()
        .find(|wire| wire.dst_port == sidechain)
        .expect("the pan -> sidechain edge paints a wire");
    assert_eq!(wire.dst, ids.plugin);
    assert!(
        world
            .wires
            .iter()
            .any(|wire| wire.src == ids.gain && wire.dst == ids.pan),
        "the session's own gain -> pan edge still paints"
    );
    // plugin -> gain closes the loop over gain -> pan -> plugin(sidechain):
    // the painted sidechain wire alone is enough for the walk.
    assert!(world.would_cycle(ids.plugin, ids.gain));
    assert!(!world.would_cycle(ids.gain, ids.plugin));
    assert_eq!(
        world
            .resolve_candidate(
                PortTarget {
                    id: ids.plugin_out,
                    direction: PortDirection::Output,
                },
                PortTarget {
                    id: ids.gain_in,
                    direction: PortDirection::Input,
                },
                ids.gain,
                false,
            )
            .status,
        CandidateStatus::Cycles
    );
    // A node's own output back into its sidechain is a self-loop.
    assert_eq!(
        world
            .resolve_candidate(
                PortTarget {
                    id: ids.plugin_out,
                    direction: PortDirection::Output,
                },
                PortTarget {
                    id: sidechain,
                    direction: PortDirection::Input,
                },
                ids.plugin,
                false,
            )
            .status,
        CandidateStatus::Cycles
    );
}

#[test]
fn body_drops_only_propose_the_main_input() {
    use super::{CandidateStatus, PortDirection, PortTarget};
    use moiren_core::graph::SendParams;

    let (mut snapshot, ids) = sidechain_fixture();
    sync_sidechains(&mut snapshot, ids.plugin);
    let drag = PortTarget {
        id: ids.gain_out,
        direction: PortDirection::Output,
    };
    let positioned = |snapshot: &crate::service::AppSnapshot| {
        CanvasWorld::positioned(snapshot, &sidechain_positions(&ids), &Default::default())
    };
    // Drop points in world coordinates: the card's center, and a body point
    // left of the port rail that sits nearer the sidechain anchor than the
    // main one — both must resolve to the main input.
    let probe = positioned(&snapshot);
    let plugin_card = probe
        .nodes
        .iter()
        .find(|card| card.node_id == Some(ids.plugin))
        .unwrap();
    let center = (
        plugin_card.x + plugin_card.width() / 2.,
        plugin_card.y + plugin_card.height() / 2.,
    );
    let near_sidechain = (
        plugin_card.x + 30.,
        plugin_card.y + plugin_card.port_offset() + theme::card::PORT_SPACING,
    );
    let verdict = |world: CanvasWorld, at_world: (f32, f32)| {
        let frame = CanvasFrame::new(
            Arc::new(world),
            Camera {
                adjusted: true,
                ..Camera::default()
            },
            Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(1200.), px(600.)),
            },
        );
        let canvas = frame.camera.world_to_canvas(at_world);
        frame
            .connection_candidate((canvas.0, canvas.1), drag)
            .unwrap()
    };
    for at in [center, near_sidechain] {
        let free = verdict(positioned(&snapshot), at);
        assert!(free.from_body);
        assert_eq!(
            free.target,
            ConnectionTarget::Port(PortTarget {
                id: ids.plugin_main_in,
                direction: PortDirection::Input,
            }),
            "a body drop never lands on the sidechain input"
        );
        assert_eq!(free.status, CandidateStatus::Valid);
    }
    Arc::make_mut(&mut snapshot.graph)
        .graph
        .connect(ids.source_out, ids.plugin_main_in, SendParams::default())
        .unwrap();
    for at in [center, near_sidechain] {
        let occupied = verdict(positioned(&snapshot), at);
        assert_eq!(
            occupied.target,
            ConnectionTarget::Port(PortTarget {
                id: ids.plugin_main_in,
                direction: PortDirection::Input,
            }),
            "a body drop never lands on the sidechain input"
        );
        assert_eq!(occupied.status, CandidateStatus::Displacing);
    }
}

#[test]
fn the_sidechain_slot_answers_its_own_hit_at_every_zoom() {
    use super::{PortDirection, PortTarget};

    let (mut snapshot, ids) = sidechain_fixture();
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    let world = Arc::new(CanvasWorld::positioned(
        &snapshot,
        &sidechain_positions(&ids),
        &Default::default(),
    ));
    for zoom in [0.25, 0.73, 1.0] {
        // `adjusted` keeps the frame from fitting the camera over the
        // graph, so each pass runs at the zoom it names.
        let frame = CanvasFrame::new(
            world.clone(),
            Camera {
                zoom,
                adjusted: true,
                ..Camera::default()
            },
            viewport(),
        );
        let index = frame
            .world
            .nodes
            .iter()
            .position(|card| card.node_id == Some(ids.plugin))
            .unwrap();
        let target = PortTarget {
            id: sidechain,
            direction: PortDirection::Input,
        };
        let anchor = frame.nodes[index].inputs[1];
        assert_position(frame.port_position(target).unwrap(), anchor);
        assert_eq!(
            frame.hit_test((
                anchor.0 + f32::from(frame.bounds.origin.x),
                anchor.1 + f32::from(frame.bounds.origin.y)
            )),
            Some(HitTarget::Port(target)),
            "the sidechain slot hit-tests at zoom {zoom}"
        );
    }
}

#[test]
fn a_compressor_card_counts_its_sidechain_input() {
    use crate::service::{GraphEdit, ServiceContext, ServiceGraph};
    use moiren_core::graph::NodeKind;

    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Compressor,
            channels: 2,
        })
        .unwrap();
    let mut context = ServiceContext::default();
    context.graph = service;
    let snapshot = crate::service::snapshot(&context);
    let compressor = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Compressor)
        .unwrap()
        .id();
    let world = CanvasWorld::positioned(&snapshot, &Default::default(), &Default::default());
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(compressor))
        .unwrap();
    assert_eq!(
        card.input_count, 2,
        "the declared main plus sidechain input"
    );
    assert_eq!(card.input_ports.len(), 2);
    assert_eq!(card.input_ports[0].kind, moiren_core::graph::PortKind::Main);
    assert_eq!(
        card.input_ports[1].kind,
        moiren_core::graph::PortKind::Sidechain
    );
    assert_eq!(card.input_ports[1].connected_channels, None);
    assert_eq!(NodeLayout::new(card).inputs.len(), 2);
}

#[test]
fn a_sidechain_input_accepts_any_wired_width() {
    use super::{CandidateStatus, PortDirection, PortTarget};
    use moiren_core::graph::SendParams;

    let (mut snapshot, ids, mono) = sidechain_fixture_with_mono();
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    let mono_out = snapshot.graph.graph.get_node(mono).unwrap().outputs()[0].id();
    let world = CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    let drag = |id: moiren_core::graph::PortId| PortTarget {
        id,
        direction: PortDirection::Output,
    };
    let sidechain_target = PortTarget {
        id: sidechain,
        direction: PortDirection::Input,
    };
    let main_target = PortTarget {
        id: ids.plugin_main_in,
        direction: PortDirection::Input,
    };
    // Any width on this world fits the sidechain; the main input keeps the
    // strict equality rule.
    assert_eq!(
        world
            .resolve_candidate(drag(mono_out), sidechain_target, ids.plugin, false)
            .status,
        CandidateStatus::Valid
    );
    assert_eq!(
        world
            .resolve_candidate(drag(ids.source_out), sidechain_target, ids.plugin, false)
            .status,
        CandidateStatus::Valid
    );
    assert_eq!(
        world
            .resolve_candidate(drag(mono_out), main_target, ids.plugin, false)
            .status,
        CandidateStatus::Incompatible
    );
    // The wired sidechain reports the source width, not its own nominal.
    Arc::make_mut(&mut snapshot.graph)
        .graph
        .connect(mono_out, sidechain, SendParams::default())
        .unwrap();
    let wired = CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    let plugin_card = wired
        .nodes
        .iter()
        .find(|card| card.node_id == Some(ids.plugin))
        .unwrap();
    assert_eq!(
        plugin_card.input_ports[1].channels, 2,
        "the declared nominal"
    );
    assert_eq!(plugin_card.input_ports[1].connected_channels, Some(1));
    // An occupied port displaces, sidechain or not.
    assert_eq!(
        wired
            .resolve_candidate(drag(ids.source_out), sidechain_target, ids.plugin, false)
            .status,
        CandidateStatus::Displacing
    );
    Arc::make_mut(&mut snapshot.graph)
        .graph
        .connect(ids.source_out, ids.plugin_main_in, SendParams::default())
        .unwrap();
    let occupied =
        CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    assert_eq!(
        occupied
            .resolve_candidate(drag(ids.source_out), main_target, ids.plugin, false)
            .status,
        CandidateStatus::Displacing
    );
}

#[test]
fn an_input_started_drag_is_judged_against_the_output_it_lands_on() {
    use super::{CandidateStatus, PortDirection, PortTarget};
    use moiren_core::graph::PortId;

    let (mut snapshot, ids, mono) = sidechain_fixture_with_mono();
    let sidechain = sync_sidechains(&mut snapshot, ids.plugin);
    let mono_node = snapshot.graph.graph.get_node(mono).unwrap();
    let mono_in = mono_node.inputs()[0].id();
    let mono_out = mono_node.outputs()[0].id();
    let world = CanvasWorld::positioned(&snapshot, &sidechain_positions(&ids), &Default::default());
    let from_input = |id: PortId| PortTarget {
        id,
        direction: PortDirection::Input,
    };
    let to_output = |id: PortId| PortTarget {
        id,
        direction: PortDirection::Output,
    };
    // Picking up an input reverses the roles: the output the pointer
    // lands on is the source, and its width is what the dragged input
    // judges. A main input never fits by being compared with itself.
    assert_eq!(
        world
            .resolve_candidate(from_input(mono_in), to_output(ids.source_out), mono, false)
            .status,
        CandidateStatus::Incompatible
    );
    assert_eq!(
        world
            .resolve_candidate(from_input(ids.gain_in), to_output(mono_out), mono, false)
            .status,
        CandidateStatus::Incompatible
    );
    // Equal widths still connect — the session's gain input is wired, so
    // that drop displaces — and a sidechain takes any source from either
    // end.
    assert_eq!(
        world
            .resolve_candidate(
                from_input(ids.gain_in),
                to_output(ids.source_out),
                mono,
                false
            )
            .status,
        CandidateStatus::Displacing
    );
    assert_eq!(
        world
            .resolve_candidate(from_input(sidechain), to_output(mono_out), mono, false)
            .status,
        CandidateStatus::Valid
    );
}

#[test]
fn ghost_cards_match_the_templates_port_counts() {
    use crate::ui::pages::graph::graph_canvas_view::ghost_card_ports;
    use crate::ui::pages::graph::node_catalog::NodeTemplate;

    // The dynamics family declares its sidechain input (design 27), so its
    // ghosts carry two inputs.
    for template in [
        NodeTemplate::Compressor,
        NodeTemplate::Gate,
        NodeTemplate::Expander,
        NodeTemplate::Ducker,
        NodeTemplate::Limiter,
    ] {
        assert_eq!(ghost_card_ports(template), (2, true), "{template:?}");
    }
    for template in [NodeTemplate::Input, NodeTemplate::Tone, NodeTemplate::Bus] {
        assert_eq!(ghost_card_ports(template), (0, true), "{template:?}");
    }
    assert_eq!(ghost_card_ports(NodeTemplate::Output), (1, false));
    for template in [
        NodeTemplate::VirtualDevice,
        NodeTemplate::Gain,
        NodeTemplate::Balance,
        NodeTemplate::Eq,
        NodeTemplate::Delay,
        NodeTemplate::ChannelMapper,
        NodeTemplate::ChannelSplitter,
        NodeTemplate::Recorder,
        NodeTemplate::Meter,
        NodeTemplate::Spectrum,
        NodeTemplate::Plugin,
    ] {
        assert_eq!(ghost_card_ports(template), (1, true), "{template:?}");
    }
}

#[test]
fn plugin_drag_ghosts_advertise_the_declared_sidechain_buses() {
    use crate::ui::pages::graph::library::ghost_sidechain_inputs;
    use moiren_plugins::spec::{PluginAudioBus, PluginBusLayout, PluginBusRole};

    let bus = PluginAudioBus {
        index: 1,
        name: "Sidechain".into(),
        channels: 2,
        role: PluginBusRole::Sidechain,
        default_active: true,
    };
    // The count reads the aux-input table — the same table the drop's port
    // sync reads — not the role-filtered view, so ghost and card agree even
    // when a plugin declares plain `Aux` buses.
    let declared = PluginBusLayout {
        aux_inputs: vec![bus.clone(), bus],
        ..Default::default()
    };
    assert_eq!(ghost_sidechain_inputs(&declared), 2);
    assert_eq!(ghost_sidechain_inputs(&PluginBusLayout::default()), 0);
}

/// A media card reserves the whole transport/list/footer body: exactly
/// `MEDIA_BODY_H - BODY_H` taller than a plain card, and the port band
/// follows the body so the ports never share rows with the track window.
#[test]
fn media_card_extends_the_body_and_pushes_the_port_band_down() {
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = theme::card::MEDIA_BODY_H;
    let plain = node("gain", "Gain", "L/R").at(40., 60.).ports(true, true);
    let media_layout = NodeLayout::new(&media);
    let plain_layout = NodeLayout::new(&plain);
    let extra = theme::card::MEDIA_BODY_H - theme::card::BODY_H;
    assert_close(
        media_layout.card.size.height,
        plain_layout.card.size.height + extra,
    );
    assert_close(media_layout.inputs[0].1, plain_layout.inputs[0].1 + extra);
    assert_close(media_layout.outputs[0].1, plain_layout.outputs[0].1 + extra);
    let list = media_layout.media.as_ref().expect("media body").list;
    assert!(
        list.bottom() <= media_layout.inputs[0].1,
        "the port rail starts below the track window"
    );
}

/// The track window peeks half a row past its whole rows: the constants
/// say 5.5 rows, the body formula still adds up and grows exactly half a
/// row over the five-whole-row stack it replaced, and the laid-out list
/// window matches at scale 1.
#[test]
fn the_media_window_peeks_half_a_row_and_the_body_formula_follows() {
    use theme::card as c;
    assert_eq!(c::MEDIA_ROWS, 5);
    assert_close(
        c::MEDIA_WINDOW_ROWS,
        c::MEDIA_ROWS as f32 + c::MEDIA_PEEK_ROWS,
    );
    assert_close(c::MEDIA_LIST_H, c::MEDIA_WINDOW_ROWS * c::MEDIA_ROW_H);
    // Half a row (12 unscaled px) taller than the five-whole-row body.
    let five_row_body = c::MEDIA_CONSOLE_H
        + theme::SPACE_2
        + c::MEDIA_ROWS as f32 * c::MEDIA_ROW_H
        + c::MEDIA_ROW_GAP
        + c::MEDIA_FOOTER_H;
    assert_close(
        c::MEDIA_BODY_H,
        five_row_body + c::MEDIA_PEEK_ROWS * c::MEDIA_ROW_H,
    );
    // The laid-out regions agree with the formula at scale 1.
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = c::MEDIA_BODY_H;
    let layout = NodeLayout::new(&media);
    let m = layout.media.as_ref().expect("media body");
    assert_close(m.list.size.height, c::MEDIA_LIST_H);
    assert_close(m.footer.origin.y, m.list.bottom() + c::MEDIA_ROW_GAP);
    assert_close(m.footer.bottom(), layout.body.bottom());
}

/// The media body is a stack of regions (console / list / footer) with
/// disjoint action rects inside each; every rect stays inside the body and
/// the footer children hang vertically centered on the footer row.
#[test]
fn media_layout_regions_stay_inside_the_body_without_overlaps() {
    use theme::card as c;
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = c::MEDIA_BODY_H;
    let layout = NodeLayout::new(&media);
    let body = layout.body;
    let m: &MediaLayout = layout.media.as_ref().expect("media body");
    // The regions stack in order with exactly the gaps the body height
    // formula adds up: the console (cover row, one gap, the wave strip),
    // one gap, the list, the row gap, the footer.
    assert_close(m.list.size.height, c::MEDIA_LIST_H);
    assert_close(m.footer.size.height, c::MEDIA_FOOTER_H);
    assert_close(m.wave.size.height, c::MEDIA_WAVE_H);
    assert_close(
        m.wave.origin.y,
        body.origin.y + c::MEDIA_CONSOLE_H - c::MEDIA_WAVE_H,
    );
    assert!(m.wave.bottom() + theme::SPACE_2 <= m.list.top());
    assert!(m.list.bottom() + c::MEDIA_ROW_GAP <= m.footer.top());
    for region in [m.cover, m.wave, m.list, m.footer] {
        assert!(body.contains(&region.origin));
        // Corners compare inclusively: the regions share the body's edges.
        assert!(region.right() <= body.right() && region.bottom() <= body.bottom());
    }
    // The transport row is a band of the console, not a stacked region:
    // its buttons sit above the wave and rest on the cover tile's bottom
    // edge.
    assert_close(m.transport.size.height, c::MEDIA_BTN);
    assert!(m.transport.bottom() <= m.wave.top());
    assert_close(m.transport.bottom(), m.cover.bottom());
    // Transport slots: one size, one row, no overlaps, mode after a double
    // gap, clock closing the row on the right.
    let slots = [m.prev, m.play, m.next, m.mode];
    for slot in &slots {
        assert_eq!(slot.size, size(c::MEDIA_BTN, c::MEDIA_BTN));
        // The row is exactly one slot tall: the slots span it fully, so
        // corners compare inclusively via an inset point (`contains` is
        // exclusive at the max edge).
        assert!(m.transport.contains(&slot.origin));
        assert!(
            m.transport
                .contains(&point(slot.right() - 1., slot.bottom() - 1.))
        );
    }
    for (a, b) in slots.iter().zip(slots.iter().skip(1)) {
        assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
    }
    assert_close(
        m.mode.origin.x - (m.next.origin.x + m.next.size.width),
        2. * c::MEDIA_BTN_GAP,
    );
    assert!(m.clock.bounds.left() > m.mode.right());
    assert!(m.transport.contains(&m.clock.bounds.origin));
    assert_close(m.clock.bounds.right(), body.right());
    assert!(m.notice.bounds.top() > m.list.top());
    assert!(m.notice.bounds.bottom() < m.list.bottom());
    // Footer children: fixed sizes, no overlaps, clear hugging the body's
    // inner right edge, everything vertically centered on the footer row.
    assert_eq!(
        m.playlist_chip.size,
        size(c::MEDIA_PLAYLIST_CHIP_W, c::MEDIA_CHIP_H)
    );
    assert_eq!(m.import_files.size, size(c::MEDIA_BTN, c::MEDIA_BTN));
    assert_eq!(m.import_folder.size, size(c::MEDIA_BTN, c::MEDIA_BTN));
    assert_eq!(m.clear.size, size(c::MEDIA_CLEAR_W, c::MEDIA_CHIP_H));
    let footer = [m.playlist_chip, m.import_files, m.import_folder, m.clear];
    for (a, b) in footer.iter().zip(footer.iter().skip(1)) {
        assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
    }
    for rect in &footer {
        assert!(m.footer.contains(&rect.origin));
        // The clear column shares the body's right edge, so corners compare
        // inclusively.
        assert!(rect.right() <= m.footer.right() && rect.bottom() <= m.footer.bottom());
        assert_close(
            rect.origin.y,
            m.footer.origin.y + (m.footer.size.height - rect.size.height) / 2.,
        );
    }
    assert_close(m.clear.right(), body.right());
}

/// The console's own geometry: the cover tile anchors the body's top-left,
/// the title and artist stack in the text column right of it inside the
/// now-playing block, the block ends where the transport row starts, and
/// the wave strip sits between the console and the list window.
#[test]
fn media_console_stacks_cover_now_playing_transport_wave_and_list_in_the_body() {
    use theme::card as c;
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = c::MEDIA_BODY_H;
    let layout = NodeLayout::new(&media);
    let body = layout.body;
    let m: &MediaLayout = layout.media.as_ref().expect("media body");
    // The cover tile: square, at the body's origin, `MEDIA_COVER` on a
    // side.
    assert_eq!(m.cover.origin, body.origin);
    assert_eq!(m.cover.size, size(c::MEDIA_COVER, c::MEDIA_COVER));
    // The text column starts one SPACE_2 past the tile and runs to the
    // body's inner edge; the title rests on the body's top and the artist
    // follows it directly.
    let text_left = body.origin.x + c::MEDIA_COVER + theme::SPACE_2;
    assert_close(m.title.bounds.origin.x, text_left);
    assert_close(m.artist.bounds.origin.x, text_left);
    assert_close(m.title.bounds.right(), body.right());
    assert_close(m.artist.bounds.right(), body.right());
    assert_close(m.title.bounds.origin.y, body.origin.y);
    assert_close(m.artist.bounds.origin.y, m.title.bounds.bottom());
    assert!(!m.title.bounds.intersects(&m.artist.bounds));
    // The now-playing block: the body's full width from the top down to
    // the transport row. It covers the title and artist rows; the cover
    // tile overlaps its left part by design (the hit test judges the tile
    // first), so the two are not required to be disjoint.
    assert_eq!(m.now_playing.origin, body.origin);
    assert_close(m.now_playing.size.width, body.size.width);
    assert_close(m.now_playing.bottom(), m.transport.top());
    assert!(m.now_playing.contains(&m.title.bounds.origin));
    assert!(m.now_playing.contains(&m.artist.bounds.origin));
    // `contains` is exclusive at the max edge, so the shared right edge is
    // probed one pixel inside.
    assert!(m.now_playing.contains(&point(
        m.title.bounds.right() - 1.,
        m.title.bounds.bottom() - 1.
    )));
    assert!(m.now_playing.contains(&point(
        m.artist.bounds.right() - 1.,
        m.artist.bounds.bottom() - 1.
    )));
    // Transport slots hang off the text column's left edge, never over the
    // tile, and the whole row stays within the block's band.
    assert!(m.transport.origin.x > m.cover.right());
    assert!(!m.transport.intersects(&m.cover));
    assert_close(m.transport.origin.x, text_left);
    assert_close(m.transport.right(), body.right());
    // The clock: inside the transport row, its right edge on the body's.
    assert!(m.clock.bounds.left() >= m.mode.right());
    assert!(m.transport.contains(&m.clock.bounds.origin));
    assert!(m.transport.contains(&point(
        m.clock.bounds.right() - 1.,
        m.clock.bounds.bottom() - 1.
    )));
    assert_close(m.clock.bounds.right(), body.right());
    // The wave strip: the body's full width, one SPACE_2 under the cover
    // row and one SPACE_2 above the list window.
    assert_close(m.wave.origin.x, body.origin.x);
    assert_close(m.wave.size.width, body.size.width);
    assert_close(m.wave.origin.y, m.cover.bottom() + theme::SPACE_2);
    assert_close(m.list.origin.y, m.wave.bottom() + theme::SPACE_2);
    // The list window keeps its height (whole rows plus the peek half-row)
    // and the scroll range stays whole rows.
    assert_close(m.list.size.height, c::MEDIA_LIST_H);
    assert_close(
        MediaLayout::scroll_limit(c::MEDIA_ROWS + 3),
        3. * c::MEDIA_ROW_H,
    );
}

/// The row window is a strict grid: scroll 0 pins row 0 to the window top,
/// out-of-range scroll clamps to the limit, rows past the window land
/// outside it (the caller clips), and short lists cannot scroll at all.
#[test]
fn media_rows_scroll_clamp_and_window_layout() {
    use theme::card as c;
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = c::MEDIA_BODY_H;
    let m = NodeLayout::new(&media).media.expect("media body");
    // Unscaled limits: whole rows only, zero for short lists.
    assert_close(MediaLayout::scroll_limit(3), 0.);
    assert_close(MediaLayout::scroll_limit(c::MEDIA_ROWS), 0.);
    assert_close(
        MediaLayout::scroll_limit(c::MEDIA_ROWS + 2),
        2. * c::MEDIA_ROW_H,
    );
    // Scroll 0 pins row 0 to the window top.
    let first: &MediaRowLayout = &m.row(9, 0, 0.);
    assert_close(first.bounds.top(), m.list.top());
    assert_close(first.bounds.size.height, c::MEDIA_ROW_H);
    assert_close(first.bounds.size.width, m.list.size.width);
    // Out-of-range scroll clamps to the limit: the last row rests on the
    // window's last whole-row slot; the empty peek strip below it says
    // nothing further down.
    let clamped = m.row(9, 8, 999.);
    assert_close(
        clamped.bounds.top(),
        m.list.bottom() - (1. + c::MEDIA_PEEK_ROWS) * c::MEDIA_ROW_H,
    );
    assert_close(
        clamped.bounds.bottom(),
        m.list.bottom() - c::MEDIA_PEEK_ROWS * c::MEDIA_ROW_H,
    );
    // A row past the window keeps its rect outside it (the caller clips).
    let beyond = m.row(9, 9, 0.);
    assert!(beyond.bounds.top() >= m.list.bottom());
    // Row columns: handle, title eating the middle, right-aligned duration
    // flush before the remove column on the right edge.
    assert_close(first.handle.size.width, c::MEDIA_HANDLE_W);
    assert_close(first.remove.size.width, c::MEDIA_REMOVE_W);
    assert_close(first.remove.right(), first.bounds.right());
    assert_close(first.duration.bounds.right(), first.remove.left());
    assert_close(first.duration.bounds.size.width, c::MEDIA_DURATION_W);
    assert!(first.title.bounds.left() > first.handle.right());
    assert!(first.title.bounds.right() < first.duration.bounds.left());
    for rect in [
        first.handle,
        first.remove,
        first.title.bounds,
        first.duration.bounds,
    ] {
        assert!(first.bounds.contains(&rect.origin));
        // The remove column shares the row's right edge, so corners compare
        // inclusively.
        assert!(rect.right() <= first.bounds.right() && rect.bottom() <= first.bounds.bottom());
    }
}

/// The media body projects like every other card region and keeps its row
/// math consistent in the projected space; shifting a projected layout by a
/// drag offset equals projecting the moved node.
#[test]
fn media_layout_projects_with_the_camera_and_follows_drags() {
    use theme::card as c;
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Playing,
        mode: crate::service::PlayMode::ListLoop,
        playlist_name: "Radio".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = c::MEDIA_BODY_H;
    let layout = NodeLayout::new(&media);
    for zoom in [0.25, 0.89, 2.] {
        let camera = Camera {
            pan_x: 31.,
            pan_y: -17.,
            zoom,
            adjusted: true,
        };
        let projected = layout.project(camera);
        let m = projected.media.as_ref().expect("projected media body");
        assert_close(m.list.size.height, c::MEDIA_LIST_H * zoom);
        assert_close(m.transport.size.height, c::MEDIA_BTN * zoom);
        assert_close(m.wave.size.height, c::MEDIA_WAVE_H * zoom);
        assert_close(m.footer.size.height, c::MEDIA_FOOTER_H * zoom);
        assert_eq!(
            m.import_files.size,
            size(c::MEDIA_BTN * zoom, c::MEDIA_BTN * zoom)
        );
        assert_position(
            (m.footer.origin.x, m.footer.origin.y),
            camera.world_to_canvas((
                layout.body.origin.x,
                layout.body.origin.y
                    + (c::MEDIA_CONSOLE_H + theme::SPACE_2 + c::MEDIA_LIST_H + c::MEDIA_ROW_GAP)
                        * 1.,
            )),
        );
        // Row math in the projected space: unscaled scroll in, scaled rects
        // out.
        let first = m.row(9, 0, 0.);
        assert_close(first.bounds.top(), m.list.top());
        assert_close(first.bounds.size.height, c::MEDIA_ROW_H * zoom);
        // The scroll range is the offsets' own unit at every zoom: scaled
        // with the camera it left the list short of its end when zoomed out
        // and scrolling into blank rows when zoomed in. Scrolled to the end,
        // the last row rests on the window's last whole-row slot; the peek
        // half-row below it stays empty at every zoom.
        let range = (9 - c::MEDIA_ROWS) as f32 * c::MEDIA_ROW_H;
        assert_close(MediaLayout::scroll_limit(9), range);
        let last = m.row(9, 8, MediaLayout::scroll_limit(9));
        assert_close(
            last.bounds.bottom(),
            m.list.bottom() - c::MEDIA_PEEK_ROWS * c::MEDIA_ROW_H * zoom,
        );
        // A drag shift equals the moved node's own projection.
        let (dx, dy) = (23., -11.);
        let mut moved = media.clone();
        moved.x += dx / zoom;
        moved.y += dy / zoom;
        let moved_media = NodeLayout::new(&moved)
            .project(camera)
            .media
            .expect("moved media body");
        let shifted = projected
            .media
            .clone()
            .expect("media body")
            .translated(dx, dy);
        for (a, b) in [
            (shifted.cover, moved_media.cover),
            (shifted.now_playing, moved_media.now_playing),
            (shifted.wave, moved_media.wave),
            (shifted.transport, moved_media.transport),
            (shifted.list, moved_media.list),
            (shifted.footer, moved_media.footer),
            (shifted.prev, moved_media.prev),
            (shifted.mode, moved_media.mode),
            (shifted.playlist_chip, moved_media.playlist_chip),
            (shifted.clear, moved_media.clear),
        ] {
            assert_close(a.origin.x, b.origin.x);
            assert_close(a.origin.y, b.origin.y);
            assert_close(a.size.width, b.size.width);
            assert_close(a.size.height, b.size.height);
        }
        assert_close(shifted.clock.bounds.left(), moved_media.clock.bounds.left());
        assert_close(shifted.title.bounds.left(), moved_media.title.bounds.left());
        assert_close(shifted.artist.bounds.top(), moved_media.artist.bounds.top());
        assert_close(shifted.notice.bounds.top(), moved_media.notice.bounds.top());
        assert_close(shifted.scale, moved_media.scale);
    }
}

/// The world projection collects the media card: phase and highlight come
/// from the service's `MediaCard` (the highlight falling back to the node's
/// own selection when the card has none), the list from the node's active
/// playlist with durations through `media_duration_text`, missing indexes
/// merged into the rows, and imports detected per node.
#[test]
fn media_card_projection_carries_tracks_phase_and_mode() {
    use crate::service::{
        MediaCard, MediaImport, MediaPhase, MediaState, PlayMode, Playlist, Track,
    };
    use moiren_core::graph::NodeKind;

    let mut snapshot = crate::service::snapshot(&crate::service::ServiceContext::default());
    let media_id = {
        let graph = Arc::make_mut(&mut snapshot.graph);
        let id = graph
            .graph
            .create_node(NodeKind::MediaPlaylist, 2)
            .expect("media node");
        let mut state = graph.nodes[0].clone();
        state.id = id;
        state.media = Some(MediaState {
            playlists: vec![Playlist {
                id: 0,
                name: "Radio".into(),
                tracks: vec![
                    Track {
                        path: "alpha.flac".into(),
                        title: "Alpha".into(),
                        duration_secs: Some(125),
                    },
                    Track {
                        path: "beta.mp3".into(),
                        title: "Beta".into(),
                        duration_secs: None,
                    },
                    Track {
                        path: "gamma.wav".into(),
                        title: "Gamma".into(),
                        duration_secs: Some(61),
                    },
                ],
            }],
            active: 0,
            current: Some(1),
            mode: PlayMode::Shuffle,
        });
        graph.nodes.push(state);
        graph.media = vec![MediaCard {
            node: id,
            phase: MediaPhase::Playing,
            current: Some(2),
            missing: vec![0],
            analysis: None,
        }];
        id
    };
    snapshot.media_imports = vec![MediaImport {
        node: media_id,
        playlist: 0,
        scanned: 3,
        found: 3,
    }];
    let project = |snapshot: &crate::service::AppSnapshot| {
        let positions = [(media_id, (32., 80.))].into();
        CanvasWorld::positioned(snapshot, &positions, &Default::default())
    };
    let world = project(&snapshot);
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(media_id))
        .expect("media card");
    assert!(card.body_height >= theme::card::MEDIA_BODY_H);
    let media = card.media.as_ref().expect("media projection");
    assert_eq!(media.phase, MediaPhase::Playing);
    assert_eq!(media.mode, PlayMode::Shuffle);
    assert_eq!(media.playlist_name, "Radio");
    assert_eq!(media.current, Some(2), "the card highlight wins");
    assert!(media.importing, "the pending import marks the card");
    assert_eq!(media.tracks.len(), 3);
    assert_eq!(media.tracks[0].title, "Alpha");
    assert_eq!(
        media.tracks[0].duration,
        crate::ui::presentation::media_duration_text(Some(125))
    );
    assert_eq!(
        media.tracks[1].duration,
        crate::ui::presentation::media_duration_text(None)
    );
    assert!(media.tracks[0].missing, "the missing index marks its row");
    assert!(!media.tracks[1].missing);
    assert!(!media.tracks[2].missing);
    // Without an analysis the console rests on its defaults.
    assert_eq!(
        media.console,
        crate::ui::pages::graph::graph_canvas::CardConsole::default()
    );
    // Nodes that are not media playlists carry no media state.
    assert!(world.nodes.iter().any(|card| card.media.is_none()));

    // With an analysis on the service card, the console carries the
    // highlighted track's artist and peaks: the highlight (`current: 2`)
    // resolves to a track of the active list, and the analysis rides the
    // card, not the track.
    let mut analyzed = snapshot.clone();
    let analysis = crate::service::AnalysisCache::default().insert(
        "beta.mp3".into(),
        Some("Anonym".into()),
        vec![9; crate::service::WAVE_COLUMNS],
        None,
    );
    Arc::make_mut(&mut analyzed.graph).media[0].analysis = Some(analysis);
    let analyzed_world = project(&analyzed);
    let media = analyzed_world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(media_id))
        .and_then(|card| card.media.as_ref())
        .expect("media projection");
    assert_eq!(media.console.artist.as_deref(), Some("Anonym"));
    assert_eq!(
        media.console.peaks.as_deref().map(|peaks| peaks.len()),
        Some(crate::service::WAVE_COLUMNS)
    );
    assert!(media.console.cover.is_none());

    // An analysis that found no peaks keeps its artist but leaves the
    // peaks slot empty (the wave paints its bare base).
    let mut quiet = snapshot.clone();
    let quiet_analysis = crate::service::AnalysisCache::default().insert(
        "beta.mp3".into(),
        Some("Anonym".into()),
        Vec::new(),
        None,
    );
    Arc::make_mut(&mut quiet.graph).media[0].analysis = Some(quiet_analysis);
    let quiet_world = project(&quiet);
    let media = quiet_world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(media_id))
        .and_then(|card| card.media.as_ref())
        .expect("media projection");
    assert_eq!(media.console.artist.as_deref(), Some("Anonym"));
    assert!(media.console.peaks.is_none());
    assert!(media.console.cover.is_none());

    // Without a service card the phase rests at Stopped and the highlight
    // falls back to the node's own selection; with no import under way the
    // flag clears.
    let mut idle = snapshot.clone();
    idle.media_imports.clear();
    Arc::make_mut(&mut idle.graph).media.clear();
    let world = project(&idle);
    let card = world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(media_id))
        .expect("media card");
    let media = card.media.as_ref().expect("media projection");
    assert_eq!(media.phase, MediaPhase::Stopped);
    assert_eq!(media.current, Some(1), "the selection is the fallback");
    assert!(!media.importing);
    assert_eq!(
        media.console,
        crate::ui::pages::graph::graph_canvas::CardConsole::default(),
        "no service card, no console readouts"
    );
}

/// A media card world at zoom 1 with `tracks` fake rows and a preset
/// (unscaled) list offset; the harvest id makes the scroll map key real.
fn media_hit_frame(tracks: usize, scroll: f32) -> (CanvasFrame, moiren_core::graph::NodeId) {
    let ((id, _), _) = id_fixture();
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.node_id = Some(id);
    media.body_height = theme::card::MEDIA_BODY_H;
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: (0..tracks)
            .map(|index| super::CardTrack {
                title: format!("Track {index}"),
                duration: "—".into(),
                missing: false,
            })
            .collect(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    let mut frame = CanvasFrame::new(
        Arc::new(CanvasWorld::new(vec![media], Vec::new())),
        Camera {
            adjusted: true,
            ..Camera::default()
        },
        viewport(),
    );
    frame.media_scroll.insert(id, scroll);
    (frame, id)
}

/// Every media control rect answers as its own `HitTarget::Media` — inner
/// controls own their presses, so none of them can be read as the card
/// beneath (which would start a drag or a selection).
#[test]
fn media_transport_and_footer_controls_own_their_hits() {
    let (frame, _) = media_hit_frame(3, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    for (bounds, control) in [
        (&m.prev, MediaControl::Prev),
        (&m.play, MediaControl::PlayPause),
        (&m.next, MediaControl::Next),
        (&m.mode, MediaControl::Mode),
        (&m.playlist_chip, MediaControl::PlaylistChip),
        (&m.import_files, MediaControl::ImportFiles),
        (&m.import_folder, MediaControl::ImportFolder),
        (&m.clear, MediaControl::Clear),
    ] {
        assert_eq!(
            hit(bounds),
            Some(HitTarget::Media {
                node: "media",
                control
            }),
            "{control:?} must answer for its own rect"
        );
    }
}

/// The console answers its own hits: the cover tile and the title rows
/// resolve to the identity block (`NowPlaying`, the tile judged before the
/// block it overlaps) and the waveform strip to `Seek`, ordered after the
/// transport slots and before the footer actions.
#[test]
fn the_console_tile_wave_and_title_answer_their_own_hits() {
    let (frame, _) = media_hit_frame(3, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    for (bounds, control) in [
        (&m.cover, MediaControl::NowPlaying),
        (&m.title.bounds, MediaControl::NowPlaying),
        (&m.artist.bounds, MediaControl::NowPlaying),
        (&m.wave, MediaControl::Seek),
    ] {
        assert_eq!(
            hit(bounds),
            Some(HitTarget::Media {
                node: "media",
                control
            }),
            "{control:?} must answer for its own rect"
        );
    }
    // The transport slots keep priority over the wave and the identity
    // block, so a press on a button never reads as a seek or a select.
    for (bounds, control) in [
        (&m.prev, MediaControl::Prev),
        (&m.play, MediaControl::PlayPause),
        (&m.next, MediaControl::Next),
        (&m.mode, MediaControl::Mode),
    ] {
        assert_eq!(
            hit(bounds),
            Some(HitTarget::Media {
                node: "media",
                control
            })
        );
    }
    // The cover tile overlaps the identity block's left part; the tile is
    // judged first, and both name the same control anyway.
    assert!(m.cover.intersects(&m.now_playing));
}

/// A row splits into three disjoint zones (handle / body / remove) and the
/// window's blank rest below the rows is the `List` target — the wheel and
/// drop surface that never reads as a row.
#[test]
fn media_rows_hit_handle_remove_body_and_the_blank_below_the_rows() {
    let (frame, _) = media_hit_frame(3, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    let row = m.row(3, 0, 0.);
    // `MediaControl::row` names the row a hit control belongs to (F2b's
    // reorder gesture resolves its source row through it).
    assert_eq!(MediaControl::Handle { index: 0 }.row(), Some(0));
    assert_eq!(MediaControl::Row { index: 2 }.row(), Some(2));
    assert_eq!(MediaControl::Remove { index: 3 }.row(), Some(3));
    assert_eq!(MediaControl::Clear.row(), None);
    for (bounds, control) in [
        (&row.handle, MediaControl::Handle { index: 0 }),
        (&row.remove, MediaControl::Remove { index: 0 }),
    ] {
        assert_eq!(
            hit(bounds),
            Some(HitTarget::Media {
                node: "media",
                control
            })
        );
    }
    // The body zone: anything between the handle's right edge and the
    // remove column answers as the row itself.
    let body = Bounds {
        origin: point(row.handle.right() + 1., row.bounds.origin.y + 1.),
        size: size(
            row.remove.left() - row.handle.right() - 2.,
            row.bounds.size.height - 2.,
        ),
    };
    assert_eq!(
        hit(&body),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::Row { index: 0 }
        })
    );
    // With three of five slots filled, the fourth slot's area is blank
    // list window — the List target, not a row and not the card.
    let blank = Bounds {
        origin: point(
            m.list.origin.x + 1.,
            m.list.origin.y + 3. * theme::card::MEDIA_ROW_H + 1.,
        ),
        size: size(m.list.size.width - 2., theme::card::MEDIA_ROW_H - 2.),
    };
    assert_eq!(
        hit(&blank),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::List
        })
    );
}

/// The window's extra half-row keeps the next row's upper strip live: the
/// peeked row answers inside the window; past the bottom edge — the rest
/// of that row, the list/footer gap and every row after — the row walk
/// resolves nothing.
#[test]
fn media_rows_past_the_window_hit_only_within_the_peek() {
    let (frame, _) = media_hit_frame(7, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    // Row 4 is exactly the window's last whole slot.
    let last_visible = m.row(7, 4, 0.);
    assert_eq!(
        hit(&last_visible.bounds),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::Row { index: 4 }
        })
    );
    // Row 5's upper half pokes into the window (the peek) and answers as
    // that row — the visible sign that the list goes on below.
    let peeked = m.row(7, 5, 0.);
    let probe = point(peeked.bounds.origin.x + 60., peeked.bounds.origin.y + 2.);
    assert!(m.list.contains(&probe));
    let peek_strip = Bounds {
        origin: probe,
        size: size(4., 4.),
    };
    assert_eq!(
        hit(&peek_strip),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::Row { index: 5 }
        })
    );
    // Row 5's lower half lies past the window's bottom edge; a point there
    // (in the list/footer gap) is off the window and off every control.
    let below = frame.window_rect(Bounds {
        origin: point(peeked.bounds.origin.x + 60., peeked.bounds.origin.y + 14.),
        size: size(4., 4.),
    });
    assert!(!m.list.contains(&point(
        peeked.bounds.origin.x + 60.,
        peeked.bounds.origin.y + 14.
    )));
    assert!(!matches!(
        frame.hit_test((f32::from(below.origin.x), f32::from(below.origin.y))),
        Some(HitTarget::Media { .. })
    ));
    // Row 6's rect starts a whole half-row below the window: no point of it
    // passes the list gate, so the row walk never reaches it. The spot
    // answers as whatever else sits under it (the footer row here), never
    // as a list row control.
    let hidden = m.row(7, 6, 0.);
    assert!(hidden.bounds.origin.y >= m.list.bottom());
    let probe = point(hidden.bounds.origin.x + 60., hidden.bounds.origin.y + 2.);
    assert!(!m.list.contains(&probe));
    assert!(!matches!(
        frame.hit_test((probe.x, probe.y)),
        Some(HitTarget::Media {
            control: MediaControl::Row { .. }
                | MediaControl::Handle { .. }
                | MediaControl::Remove { .. },
            ..
        })
    ));
}

/// The list offset scrolls the window's contents: the window's first slot
/// shows row 0 at rest and row 1 once one row has scrolled past.
#[test]
fn the_media_list_offset_scrolls_which_row_the_first_slot_hits() {
    fn hit_slot(frame: &CanvasFrame, slot: Bounds<f32>) -> Option<HitTarget<'_>> {
        let center = frame.window_rect(slot).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    }
    let (rest, _) = media_hit_frame(7, 0.);
    let (scrolled, _) = media_hit_frame(7, theme::card::MEDIA_ROW_H);
    let m = rest.nodes[0].media.as_ref().expect("media body");
    // The window's first slot, whatever fills it.
    let slot = m.row(7, 0, 0.).bounds;
    assert_eq!(
        hit_slot(&rest, slot),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::Row { index: 0 }
        })
    );
    assert_eq!(
        hit_slot(&scrolled, slot),
        Some(HitTarget::Media {
            node: "media",
            control: MediaControl::Row { index: 1 }
        })
    );
}

/// `scrollable_media_list` mirrors the application list's contract: whole
/// rows only, `None` while everything fits or the cursor sits elsewhere on
/// the card, and the limit in the offsets' own (unscaled) unit.
#[test]
fn the_media_list_scrolls_only_past_its_fixed_rows() {
    let (frame, _) = media_hit_frame(3, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    let at = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        point(px(f32::from(center.x)), px(f32::from(center.y)))
    };
    // Three of five slots filled: nothing to scroll, even on the list.
    assert_eq!(frame.scrollable_media_list(at(&m.list)), None);
    // The transport row is never a scroll target.
    let (frame, id) = media_hit_frame(7, 0.);
    let m = frame.nodes[0].media.as_ref().expect("media body");
    assert_eq!(frame.scrollable_media_list(at(&m.mode)), None);
    // Seven tracks hold two whole rows behind the window.
    let (node, limit, scale) = frame
        .scrollable_media_list(at(&m.list))
        .expect("a 7-track list scrolls");
    assert_eq!(node, id);
    assert_close(limit, 2. * theme::card::MEDIA_ROW_H);
    assert_close(scale, 1.);
}

/// The media card carries the virtual input's right strip: exactly one
/// `VirtualInputGain` knob, with the fader track and the meter tracks side
/// by side right of the body, the readout owning the line above, each zone
/// answering its own hit — and no other card kind grows the flag.
#[test]
fn media_card_projects_the_strip_fader_with_disjoint_meter_and_knob_hits() {
    let mut media = node("media", "Media", "L/R").at(40., 60.).ports(true, true);
    media.media = Some(super::CardMedia {
        phase: crate::service::MediaPhase::Stopped,
        mode: crate::service::PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: Vec::new(),
        current: None,
        importing: false,
        console: Default::default(),
    });
    media.body_height = theme::card::MEDIA_BODY_H;
    media.knobs.push(super::CardKnob {
        control: super::KnobControl::VirtualInputGain,
        label: "Gain".into(),
        value_text: "+0.0".into(),
        position: 0.5,
        origin: 0.75,
    });
    // A gain card keeps its horizontal fader and the bare meter gutter:
    // only the strip-fader kinds carry the output fader.
    let mut gain = node("gain", "Gain", "L/R").at(420., 60.).ports(true, true);
    gain.knobs.push(super::CardKnob {
        control: super::KnobControl::GainLevel,
        label: "Gain".into(),
        value_text: "0.0 dB".into(),
        position: 0.5,
        origin: 0.,
    });
    gain.body_height = theme::card::KNOB_BODY_H;
    let frame = CanvasFrame::new(
        Arc::new(CanvasWorld::new(vec![media, gain], Vec::new())),
        Camera {
            adjusted: true,
            ..Camera::default()
        },
        viewport(),
    );
    let layout = &frame.nodes[0];
    assert_eq!(frame.world.nodes[0].knobs.len(), 1, "one strip knob");
    assert_eq!(
        frame.world.nodes[0].knobs[0].control,
        super::KnobControl::VirtualInputGain
    );
    assert!(layout.output_fader);
    assert!(
        !layout.virtual_fader,
        "the media card must not grow the application-list flag"
    );
    assert!(!frame.nodes[1].output_fader, "the gain card stays bare");
    // The wider card pays for the strip: with the base width the body would
    // lose 20 px to the fader gutter and the footer's ends would overlap.
    assert_close(frame.world.nodes[0].width(), theme::card::MEDIA_CARD_W);
    let media_layout = MediaLayout::new(layout.body, 1.);
    assert!(
        media_layout.clear.left() >= media_layout.import_folder.right(),
        "the footer's clear column must not run into the import buttons"
    );

    // The strip reserves the virtual input's gutter: one SPACE_2 between
    // the body and the meter tracks.
    let knob = &layout.knobs[0];
    assert_close(
        layout.body.right(),
        layout.card.right()
            - theme::card::PADDING
            - (theme::card::VIRTUAL_INPUT_STRIP_W + theme::SPACE_2),
    );
    assert_close(layout.meter.left() - layout.body.right(), theme::SPACE_2);
    let inside = |bounds: &Bounds<f32>| {
        let corner = point(bounds.right(), bounds.bottom());
        layout.card.contains(&bounds.origin) && layout.card.contains(&corner)
    };
    assert!(inside(&layout.meter), "the meter tracks stay in the card");
    assert!(inside(&knob.dial), "the fader track stays in the card");
    assert!(
        layout.body.right() < layout.meter.left() && layout.body.right() < knob.dial.left(),
        "strip and track sit right of the body"
    );
    assert!(
        !knob.dial.intersects(&layout.meter),
        "the fader track and the meter tracks never share pixels"
    );
    // The meter columns run to the body's bottom edge; the readout owns
    // the line above the strip and aligns with the tracks' left edge.
    assert_close(layout.meter.bottom(), layout.body.bottom());
    // Clear of the meter's lamp reach too, so a click on the readout never
    // lands on the meter.
    assert!(
        knob.value.bounds.bottom() <= layout.meter.top() - theme::card::METER_LAMP_REACH,
        "the readout must stay out of the meter's lamp reach"
    );
    assert_close(knob.value.bounds.left(), layout.meter.left());
    // The cap's travel spans exactly the meter's vertical extent, like the
    // virtual input's fader.
    let axis = layout.fader_axis(&frame, knob.dial);
    let meter = frame.window_rect(layout.meter);
    assert_close(axis.center(1.), f32::from(meter.top()));
    assert_close(axis.center(0.), f32::from(meter.bottom()));

    // The fader track answers as the knob, the meter tracks as the meter.
    let hit = |bounds: &Bounds<f32>| {
        let center = frame.window_rect(*bounds).center();
        frame.hit_test((f32::from(center.x), f32::from(center.y)))
    };
    assert_eq!(
        hit(&knob.dial),
        Some(HitTarget::Knob {
            node: "media",
            control: super::KnobControl::VirtualInputGain
        })
    );
    assert_eq!(hit(&layout.meter), Some(HitTarget::Meter { node: "media" }));
}

#[test]
fn template_preview_cards_carry_their_real_controls_and_curves() {
    use super::super::node_catalog::NodeTemplate;
    let preview = |template| super::template_preview_card(template, (0., 0.), (1, true));

    let gain = preview(NodeTemplate::Gain);
    assert_eq!(gain.knobs.len(), 1);
    assert_eq!(gain.knobs[0].control, super::KnobControl::GainLevel);

    let comp = preview(NodeTemplate::Compressor);
    assert!(comp.curve.is_some());
    assert!(comp.gain_reduction);
    assert_eq!(comp.knobs.len(), 2);

    let eq = preview(NodeTemplate::Eq);
    assert!(eq.curve.is_some());

    let delay = preview(NodeTemplate::Delay);
    assert_eq!(delay.knobs.len(), 2);

    let mapper = preview(NodeTemplate::ChannelMapper);
    assert!(mapper.matrix.is_some());
    assert!(mapper.binding.is_some());

    let spectrum = preview(NodeTemplate::Spectrum);
    assert!(spectrum.spectrum);
    assert!(spectrum.binding.is_some());

    let media = preview(NodeTemplate::MediaPlaylist);
    assert!(media.media.is_some());
    assert_eq!(media.knobs.len(), 1);

    let recorder = preview(NodeTemplate::Recorder);
    assert!(recorder.recording.is_some());

    let input = preview(NodeTemplate::Input);
    assert!(input.binding.is_some());
    assert_eq!(input.knobs.len(), 1);
}
