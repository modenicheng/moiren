use std::collections::BTreeSet;

use moiren_engine::processor::StripConfig;

use super::{GraphPreparation, NodeId};

// The persisted strip state and its mode label moved to moiren-app-model;
// the graph-side re-export keeps `super::MixerState` and the service facade
// stable. Preparation lowers it through `MixerState::config`.
use moiren_app_model::{MixerModeLabel, MixerState};

impl GraphPreparation {
    pub(crate) fn mixer_configs(&self) -> Vec<(NodeId, StripConfig)> {
        let solos: BTreeSet<_> = self
            .nodes
            .iter()
            .filter(|state| state.mixer.solo)
            .map(|state| state.id)
            .collect();
        let reachable = |upstream: bool| {
            let mut included = solos.clone();
            let mut pending: Vec<_> = solos.iter().copied().collect();
            while let Some(node) = pending.pop() {
                for edge in self.graph.edges() {
                    let (from, to) = if upstream {
                        (edge.dst(), edge.src())
                    } else {
                        (edge.src(), edge.dst())
                    };
                    if from == node && included.insert(to) {
                        pending.push(to);
                    }
                }
            }
            included
        };
        let mut audible = reachable(true);
        audible.extend(reachable(false));
        self.graph
            .nodes()
            .iter()
            .map(|node| {
                let state = self
                    .nodes
                    .iter()
                    .find(|state| state.id == node.id())
                    .expect("validated mixer state");
                (
                    node.id(),
                    state.mixer.config(
                        node.strip_channels(),
                        solos.is_empty() || audible.contains(&node.id()),
                    ),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{GraphEdit, ServiceGraph};
    use moiren_core::graph::{NodeKind, SendParams};

    #[test]
    fn balance_validation_rejects_invalid_edits_without_changing_the_graph() {
        let mut service = ServiceGraph::default();
        let before = service.snapshot();
        let node = before.nodes[0].id;
        for balance in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.01, 1.01] {
            assert!(
                service
                    .edit(GraphEdit::SetMixer {
                        node,
                        state: MixerState {
                            balance,
                            ..Default::default()
                        },
                    })
                    .is_err()
            );
            assert_eq!(service.snapshot().nodes[0].mixer, before.nodes[0].mixer);
        }
        for balance in [-1.0, 0.0, 1.0] {
            assert!(
                MixerState {
                    balance,
                    ..Default::default()
                }
                .valid(2)
            );
        }
    }

    #[test]
    fn solo_keeps_ancestors_and_descendants_but_silences_parallel_sources() {
        let mut service = ServiceGraph::default();
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Source,
                channels: 2,
            })
            .unwrap();
        let before = service.snapshot();
        let gain = before
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Gain)
            .unwrap()
            .id();
        let other = before.nodes.last().unwrap().id;
        service
            .edit(GraphEdit::SetMixer {
                node: gain,
                state: MixerState {
                    solo: true,
                    gain: 0.5,
                    ..Default::default()
                },
            })
            .unwrap();
        let configs = service.preparation().mixer_configs();
        assert!(configs.iter().find(|(id, _)| *id == other).unwrap().1.muted);
        assert!(
            configs
                .iter()
                .filter(|(id, _)| *id != other)
                .all(|(_, config)| !config.muted)
        );
        assert_eq!(service.snapshot().graph.edges(), before.graph.edges());
        assert_eq!(SendParams::default().gain, 1.);
    }
}
