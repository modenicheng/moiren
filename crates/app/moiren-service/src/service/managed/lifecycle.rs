use super::*;

impl ManagedDriver {
    pub(super) fn retire(&mut self, c: &mut ServiceContext) {
        self.exports_runtime.revoke();
        let generation = c.core.generation();
        log::info!(
            target: "moiren::audio::service",
            "audio owner retirement requested: generation={} owner_present={} cleaning={}",
            generation.0,
            self.owner.is_some(),
            self.cleaning,
        );
        self.spectra = None;
        c.tone_session = false;
        c.levels.retire(&mut c.signals.topics);
        c.signals.clear_node_spectra();
        c.signals.topics.node_reductions = Arc::default();
        c.signals.topics.node_effective_sources = Arc::default();
        c.active_latency_profile = None;
        c.active_audio_settings = None;
        c.stream_open_failures = Arc::default();
        c.active_execution = None;
        #[cfg(windows)]
        {
            if let Some(observations) = &self.professional_observations {
                *observations.lock().unwrap_or_else(|p| p.into_inner()) = None;
            }
            c.professional_observations = None;
            self.observation_refresh = None;
        }
        self.edits.clear();
        self.clear_parameters(c);
        // Recording workers keep running without the host. An owner swap
        // parks every session on its open file for the rebind poll; only
        // the exit path asks them to finalize and polls for the result.
        // Playback sessions do the same on their media feeds: an owner swap
        // parks them for the rebind poll, the exit path stops them so the
        // drain can finish.
        if self.exiting {
            self.retire_recordings(c);
            self.retire_playbacks(c);
        } else {
            self.detach_recordings(c);
            self.detach_playbacks(c);
        }
        if let Some(owner) = self.owner.take() {
            let Owner {
                host,
                generation,
                cleanup,
                completion,
                ..
            } = owner;
            self.cleaning += 1;
            let job: Job = Box::new(move || {
                log::info!(
                    target: "moiren::audio::service",
                    "audio owner cleanup started: generation={generation:?}",
                );
                drop(host);
                log::info!(
                    target: "moiren::audio::service",
                    "audio owner cleanup finished: generation={generation:?}",
                );
                completion.send_or_dispose(Completion::Reaped(generation), drop);
            });
            // Reserved before opening the host, so stop never needs additional
            // storage and host Drop/join always runs on the cleanup worker.
            if c.defer_reserved_cleanup(cleanup, job).is_err() {
                unreachable!("owner cleanup permit belongs to context");
            }
        }
        c.graph
            .retain_faults(|fault| fault.cause != fault_causes::PLUGIN_INIT_FAILED);
        c.graph.stopped();
        c.graph.clear_pending();
    }
    pub(super) fn apply(&mut self, c: &mut ServiceContext) {
        // Any apply — automatic or explicit — consumes the pending auto-apply
        // deadline; a structural edit during this apply re-arms it.
        self.auto_apply_deadline = None;
        if self.owner.is_none() && (self.cleaning > 0 || self.exiting) {
            return;
        }
        let retry =
            std::mem::take(&mut self.retry_failed_streams) && self.has_null_physical_stream();
        let mut preparation = c.graph.preparation();

        preparation.plugins = c.plugins.clone();
        let virtual_transport_ready = self.exports_runtime.adapter.is_some();
        c.exports.set_available(virtual_transport_ready);
        let (settings, profile) = self
            .apply_configuration
            .as_ref()
            .expect("Apply captures the requested audio configuration")
            .clone();
        let block = settings.processing.block_frames as usize;
        let mut preparation_faults = Vec::new();
        let project = preparation.configured_engine_project_with_faults(
            block,
            &settings,
            profile,
            &mut preparation_faults,
        );
        let project = match project {
            Ok(project) => {
                c.graph.replace_preparation_faults(preparation_faults);
                project
            }
            Err(failure) => {
                if self.owner.is_none() && self.cleaning == 0 {
                    c.core.failed(c.core.generation(), failure.cause.clone());
                }
                // A node-aimed failure (an unbound device, a duplicate
                // binding) lands on that node's card and strip; only a
                // genuinely graph-wide failure stays with the status bar.
                match failure.node {
                    Some(node) => c.graph.record_error_with_subject(
                        crate::service::GraphSubject::Node(node),
                        &failure.cause,
                        failure.kind,
                    ),
                    None => c.graph.record_error(failure.cause),
                }
                self.apply = false;
                return;
            }
        };
        if self.owner.as_ref().is_some_and(|o| {
            retry
                || o.document != self.document
                || o.profile != profile
                || o.audio_settings != settings
                || (o.exports != preparation.exports && {
                    let host = o.observer.read();
                    fixed_io_changed(host.active.as_deref().unwrap_or(&host.desired), &project)
                })
                || (c.core.phase() == SessionPhase::Failed
                    && c.active_execution == Some(ExecutionState::Dormant))
        }) {
            if let Ok(summary) = c.graph.managed_session_spec(c.core.desired()) {
                let _ = c.core.restart_managed_graph(summary);
            }
            self.retire(c);
            return;
        }
        if let Some(owner) = self.owner.as_mut() {
            if self.edits.len() == 16 {
                return;
            }
            let Some(apply_id) = owner.latest_apply_id.checked_add(1) else {
                c.graph
                    .record_error("The apply request identity space is exhausted");
                self.apply = false;
                return;
            };
            let values = project
                .parameter_values()
                .into_iter()
                .map(|p| (p.target, p.value))
                .collect();
            // Validation above must leave the confirmed graph's admission
            // intact. Revoke before this edit can reach the independent owner.
            self.exports_runtime.revoke();
            match owner.control.edit(move |current| {
                *current = project;
                Ok(())
            }) {
                Ok(receipt) => {
                    owner.requested_exports = preparation.exports;
                    owner.latest_apply_id = apply_id;
                    owner.latest_apply_revision =
                        owner.latest_apply_revision.max(preparation.revision);
                    if let Ok(mut summary) = c.graph.managed_session_spec(c.core.desired()) {
                        if let Some(spec) = &mut summary {
                            spec.max_block_frames = block;
                        }
                        c.core.update_managed_desired(summary);
                    }
                    self.confirm_parameters = None;
                    self.confirmation_values.clear();
                    c.graph.preparing(owner.generation, preparation.revision);
                    self.edits.push(PendingEdit {
                        apply_id,
                        revision: preparation.revision,
                        plugin_revisions: preparation.plugin_revisions,
                        receipt,
                        values,
                    });
                    self.apply = false;
                }
                Err(error) => {
                    c.graph.record_error(error);
                    self.apply = false;
                }
            }
        } else if self.cleaning == 0 && !self.exiting {
            let mut summary = match c.graph.managed_session_spec(c.core.desired()) {
                Ok(summary) => summary,
                Err(error) => {
                    c.core.failed(c.core.generation(), error.clone());
                    c.graph.record_error(error);
                    self.apply = false;
                    return;
                }
            };
            if let Some(spec) = &mut summary {
                spec.max_block_frames = block;
            }
            if c.core.managed_graph_desired(summary).is_err() {
                self.apply = false;
                return;
            }
            let Ok(cleanup) = c.try_reserve_cleanup() else {
                return;
            };
            let Ok(completion) = self.queue().port().try_reserve() else {
                return;
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.open_host(profile, &settings, project)
            }))
            .unwrap_or_else(|_| {
                Err(host::BackendError::Failed(
                    "backend factory panicked".into(),
                ))
            });
            match result {
                Ok(host) => {
                    log::info!(
                        target: "moiren::audio::service",
                        "audio host prepared: generation={} processing_rate={} precision={:?} block_frames={}",
                        c.core.generation().0,
                        settings.processing.sample_rate,
                        settings.processing.precision,
                        settings.processing.block_frames
                    );
                    let observer = host.observer();
                    let control = host.control();
                    let generation = c.core.generation();
                    c.graph.preparing(generation, preparation.revision);
                    self.spectra = meters::SpectrumBridge::new(c).ok();
                    // A fresh owner carries a fresh engine bus: every level
                    // lease's stale subscription unwinds, and the per-node
                    // taps re-sync from the first registry round.
                    c.levels.retire(&mut c.signals.topics);
                    self.owner = Some(Owner {
                        host,
                        control,
                        observer,
                        generation,
                        document: self.document,
                        profile,
                        audio_settings: settings,
                        requested_exports: preparation.exports.clone(),
                        exports: preparation.exports,
                        active_revision: (1, preparation.revision),
                        active_apply_id: 0,
                        latest_apply_revision: preparation.revision,
                        latest_apply_id: 0,
                        plugin_revisions: preparation.plugin_revisions,
                        cleanup,
                        completion,
                        started: None,
                    });
                }
                Err(error) => {
                    log::error!(
                        target: "moiren::audio::service",
                        "audio host preparation failed: generation={} processing_rate={} precision={:?} block_frames={} error={error}",
                        c.core.generation().0,
                        settings.processing.sample_rate,
                        settings.processing.precision,
                        settings.processing.block_frames
                    );
                    c.core.failed(c.core.generation(), error.to_string());
                    c.graph.record_error(error);
                }
            }
            self.apply = false;
        }
    }
    fn open_host(
        &self,
        profile: AudioLatencyProfile,
        settings: &AudioSettings,
        project: host::EngineProject,
    ) -> Result<AudioHost, host::BackendError> {
        log::info!(
            target: "moiren::audio::service",
            "opening audio host: processing_rate={} precision={:?} block_frames={} input_rate={:?} input_format={:?} input_buffer={:?} input_mode={:?} output_rate={:?} output_format={:?} output_buffer={:?} output_mode={:?}",
            settings.processing.sample_rate,
            settings.processing.precision,
            settings.processing.block_frames,
            settings.input.sample_rate,
            settings.input.format,
            settings.input.buffer_frames,
            settings.input.mode,
            settings.output.sample_rate,
            settings.output.format,
            settings.output.buffer_frames,
            settings.output.mode
        );
        match settings.processing.precision {
            ProcessingPrecision::F32 => {
                let backend = (self.factory)(profile, settings)?;
                EngineHost::open(self.host_config.clone(), project, backend).map(AudioHost::F32)
            }
            ProcessingPrecision::F64 => {
                let factory =
                    self.f64_factory
                        .as_ref()
                        .ok_or_else(|| host::BackendError::Unsupported {
                            kind: host::UnsupportedKind::CapabilityMissing,
                            detail: "this driver has no f64 processing backend".into(),
                        })?;
                let backend = factory(profile, settings)?;
                EngineHost::open(self.host_config.clone(), project, backend).map(AudioHost::F64)
            }
        }
        .map_err(|error| host::BackendError::Failed(error.to_string()))
    }
}

// VAD boundaries are replaceable plan processors; native device groups are
// still owned by the transport and cannot change with a plan swap.
fn fixed_io_changed(old: &host::EngineProject, new: &host::EngineProject) -> bool {
    use host::NodeConfig;
    use moiren_engine::node::{InputSource, OutputTarget};
    fn fixed(config: &NodeConfig) -> bool {
        match config {
            NodeConfig::Input(input) => matches!(
                input.source,
                InputSource::Physical(_) | InputSource::Application { .. }
            ),
            NodeConfig::Output(output) => matches!(output.target, OutputTarget::Physical(_)),
            _ => false,
        }
    }
    old.nodes
        .iter()
        .filter(|(_, config)| fixed(config))
        .ne(new.nodes.iter().filter(|(_, config)| fixed(config)))
}
