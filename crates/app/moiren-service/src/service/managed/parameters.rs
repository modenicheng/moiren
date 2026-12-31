use super::*;

impl ManagedDriver {
    pub(super) fn clear_parameters(&mut self, c: &mut ServiceContext) {
        self.unsent.clear();
        self.parameters.clear();
        self.confirm_parameters = None;
        self.confirmation_values.clear();
        // The next owner compiles strip state from the candidate, so the
        // live-value cache must re-seed from it instead of stale submissions.
        self.strip_live.clear();
        c.control = ControlSummary::default();
    }
    pub(super) fn submit_parameter(
        &mut self,
        c: &mut ServiceContext,
        target: ParameterTarget,
        value: ParamValue,
    ) {
        if self
            .owner
            .as_ref()
            .is_none_or(|owner| owner.document != self.document)
        {
            return;
        }
        if let Some(confirmation) = self.confirm_parameters.take()
            && c.graph.pending_revision() == Some(confirmation.revision)
        {
            c.graph.clear_pending();
        }
        let accepted =
            if let Some(intent) = self.unsent.iter_mut().find(|intent| intent.0 == target) {
                intent.1 = value;
                true
            } else if self.unsent.len() < 64 {
                self.unsent.push((target, value));
                true
            } else {
                c.control.dropped_parameters = c.control.dropped_parameters.saturating_add(1);
                c.graph
                    .record_error("The live parameter queue is busy; the candidate value is kept");
                false
            };
        // Drop only the superseded target from the interrupted Apply's initial
        // values so unrelated nodes still receive their compiled-default overrides.
        if accepted {
            self.confirmation_values
                .retain(|(pending, _)| *pending != target);
        }
        c.control.pending_node_parameters = self.unsent.len();
    }

    /// Submit the effective strip values (dim-folded gain, solo-audible mute)
    /// that differ from what this owner last received. `edited` names the node
    /// whose mixer state just changed; every other node whose audibility moved
    /// with a solo change is picked up by the diff. A node absent from the
    /// cache was compiled from the candidate, so it seeds silently.
    pub(super) fn sync_effective_strip_parameters(
        &mut self,
        c: &mut ServiceContext,
        edited: NodeId,
    ) {
        if self
            .owner
            .as_ref()
            .is_none_or(|owner| owner.document != self.document)
        {
            return;
        }
        let configs: BTreeMap<NodeId, moiren_engine::processor::StripConfig> =
            c.graph.mixer_configs().into_iter().collect();
        for (node, config) in &configs {
            let desired = (config.gain, config.muted);
            let changed = *node == edited
                || self
                    .strip_live
                    .get(node)
                    .is_some_and(|live| *live != desired);
            if changed {
                for (parameter, value) in [
                    (StripParameter::Gain, ParamValue::Float(config.gain)),
                    (
                        StripParameter::EffectiveMute,
                        ParamValue::Bool(config.muted),
                    ),
                ] {
                    self.submit_parameter(
                        c,
                        ParameterTarget::Strip {
                            node: *node,
                            parameter,
                        },
                        value,
                    );
                }
            }
        }
        self.strip_live = configs
            .into_iter()
            .map(|(node, config)| (node, (config.gain, config.muted)))
            .collect();
    }
}
