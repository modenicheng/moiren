//! Device-free inputs for the native Graph screenshot, outside the production service.

use crate::service::{
    AppSnapshot, ExportDirection, ExportIntent, ExportResourceState, ExportStatus, GraphEdit,
    ServiceGraph, VadApplicationMoveFailure, VadApplicationMoveResult, VadApplicationMoveStatus,
    WindowsEndpointNameObservation,
};
use moiren_core::graph::NodeKind;
use moiren_engine::node::VirtualEndpointId;
use moiren_windows_sessions::session_mixer::{
    ApplicationLevel, ApplicationMeter, ApplicationSession, EndpointSessions, SessionRowKind,
    read_application_icon,
};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) fn snapshot(mut snapshot: AppSnapshot, with_icons: bool) -> anyhow::Result<AppSnapshot> {
    let mut graph = ServiceGraph::default();
    let first_source = graph
        .snapshot()
        .node_of_kind(NodeKind::Source)
        .expect("fixture input")
        .0
        .id();
    graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Source,
            channels: 2,
        })
        .map_err(anyhow::Error::msg)?;
    let second_source = graph
        .snapshot()
        .graph
        .nodes()
        .iter()
        .rev()
        .find(|node| node.kind() == NodeKind::Source)
        .expect("second fixture input")
        .id();
    let first = VirtualEndpointId::from_bytes([1; 16]);
    let second = VirtualEndpointId::from_bytes([2; 16]);
    let exports = [
        (first, first_source, "Desktop audio"),
        (second, second_source, "Voice chat"),
    ]
    .map(|(endpoint_id, node, name)| ExportIntent {
        endpoint_id,
        direction: ExportDirection::Playback,
        name: name.into(),
        channels: 2,
        enabled: true,
        binding: Some(node),
    });
    graph
        .edit(GraphEdit::SetExports(exports.to_vec()))
        .map_err(anyhow::Error::msg)?;
    snapshot.graph = Arc::new(graph.snapshot());
    let mut sessions = BTreeMap::new();
    snapshot.exports = exports
        .into_iter()
        .enumerate()
        .map(|(index, intent)| {
            let identity = [index as u64 + 1, 0, 0];
            let name = intent.name.clone();
            let mut rows = if index == 0 {
                vec![
                    row("browser", "Google Chrome", 0.84, [0.36, 0.22]),
                    row("music", "Windows Media Player", 0.62, [1.03, 0.87]),
                    row("system", "System sounds", 1., [0.06, 0.04]),
                    row("player", "Media Player", 0.75, [0.21, 0.24]),
                    row("stream", "Browser audio", 0.90, [0.14, 0.18]),
                ]
            } else {
                vec![row("chat", "Microsoft Edge", 0.91, [0.24, 0.16])]
            };
            // One row muted in Windows, so the capture shows the greyed icon
            // and the Muted readout beside the live rows.
            if index == 0 {
                rows[3].muted = true;
            }
            if with_icons {
                for row in &mut rows {
                    row.icon = capture_icon(&row.key);
                }
            }
            sessions.insert(
                name.clone(),
                EndpointSessions {
                    native_identity: identity,
                    generation: index as u64 + 1,
                    rows,
                    error: None,
                    write_error: None,
                },
            );
            ExportStatus {
                intent,
                resource: ExportResourceState::Present,
                issue: None,
                allow_default: false,
                gate_open: false,
                active_revision: None,
                windows_name: Some(WindowsEndpointNameObservation {
                    native_identity: identity,
                    observed_qpc_100ns: None,
                    mmdevice_id: Some(name.clone()),
                    name: Some(name),
                    error: None,
                }),
                #[cfg(feature = "vad-integration-probe")]
                native_stamp: None,
            }
        })
        .collect();
    snapshot.vad_sessions = Some(Arc::new(sessions));
    snapshot.vad_application_moves = Arc::new(BTreeMap::from([
        (
            (first, "music".into()),
            VadApplicationMoveResult {
                target: second,
                status: VadApplicationMoveStatus::Failed(
                    VadApplicationMoveFailure::StreamNotObserved,
                ),
            },
        ),
        (
            (second, "chat".into()),
            VadApplicationMoveResult {
                target: first,
                status: VadApplicationMoveStatus::WaitingForStream,
            },
        ),
    ]));
    Ok(snapshot)
}

fn capture_icon(key: &str) -> Option<Arc<moiren_windows_sessions::session_mixer::ApplicationIcon>> {
    use std::path::{Path, PathBuf};
    let profile_dirs = [
        std::env::var_os("ProgramFiles"),
        std::env::var_os("ProgramFiles(x86)"),
    ];
    let relative = match key {
        "browser" => Path::new("Google/Chrome/Application/chrome.exe"),
        "music" => Path::new("Windows Media Player/wmplayer.exe"),
        "chat" => Path::new("Microsoft/Edge/Application/msedge.exe"),
        _ => return None,
    };
    profile_dirs
        .into_iter()
        .flatten()
        .find_map(|path| read_application_icon(&PathBuf::from(path).join(relative)))
}

fn row(key: &str, name: &str, volume: f32, peaks: [f32; 2]) -> ApplicationSession {
    ApplicationSession {
        key: key.into(),
        name: Some(name.into()),
        kind: SessionRowKind::Application,
        icon: None,
        instances: vec![key.into()],
        active: true,
        volume: Some(volume),
        mixed: false,
        muted: false,
        can_move: true,
        meter: Some(ApplicationMeter::from_levels(peaks.map(|peak| {
            ApplicationLevel {
                peak,
                rms: peak * 0.79,
                clip: peak >= 1.,
            }
        }))),
    }
}
