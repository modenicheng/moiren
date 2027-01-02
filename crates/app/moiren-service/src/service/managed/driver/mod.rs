//! Request dispatch and bounded projection of host work. The poll phases
//! live in sibling modules by concern: completions (cleanup worker),
//! exports, catalog (catalog/plugin-scan/VAD reconciliation), observations
//! (professional + execution projection), and ack (the Apply-ACK barrier).
use super::*;

mod ack;
mod catalog;
mod completions;
mod exports;
mod observations;

impl ServiceDriver for ManagedDriver {
    fn on_service_thread(&mut self, thread: &std::thread::Thread) {
        #[cfg(windows)]
        if let Some(worker) = &self.vad_session_worker {
            worker.set_listener(thread.clone());
        }
        #[cfg(not(windows))]
        let _ = thread;
    }

    fn request(&mut self, c: &mut ServiceContext, pool: &mut JobPool, request: AppRequest) {
        match request {
            AppRequest::CreateVirtualDevice(intent) => {
                // Publish the device without applying the audio graph.
                let mut exports = c.graph.snapshot_ref().exports.clone();
                exports.push(intent);
                let _ = c.graph.edit(GraphEdit::SetExports(exports));
            }
            AppRequest::RetryVirtualDevice(id) => {
                c.exports.request_retry(id);
            }
            AppRequest::SetExportAuthorizations(values) => {
                let previous = c.exports.authorizations.clone();
                if let Err(error) = c.exports.set_authorizations(&values) {
                    c.graph.record_error(error);
                } else if c.exports.authorizations != previous {
                    self.exports_runtime.revoke();
                    // Eligibility is fixed before native exposure. Drain the
                    // owner before the lifecycle worker replaces its resource;
                    // the session stays intended, so the next poll re-opens
                    // the host under the new authorizations.
                    if self.owner.as_ref().is_some_and(|owner| {
                        owner.exports.iter().any(|intent| {
                            intent.enabled
                                && previous.get(&intent.endpoint_id).copied().unwrap_or(false)
                                    != c.exports.effective_default_eligibility(intent)
                        })
                    }) {
                        self.apply_configuration
                            .get_or_insert_with(|| (c.audio_settings.clone(), c.latency_profile));
                        if let Ok(summary) = c.graph.managed_session_spec(c.core.desired()) {
                            let _ = c.core.restart_managed_graph(summary);
                        }
                        self.retire(c);
                        self.apply = true;
                    }
                }
            }
            AppRequest::LoadProject(document) => match c.load_project(document) {
                Ok(()) => self.reset_document(c),
                Err(error) => c.graph.record_error(error),
            },
            AppRequest::SetAudioConfiguration { settings, profile } => {
                if c.set_audio_settings(settings) {
                    c.latency_profile = profile;
                }
            }
            AppRequest::SetLatencyProfile(profile) => c.latency_profile = profile,
            AppRequest::SetAudioSettings(settings) => {
                c.set_audio_settings(settings);
            }
            AppRequest::SetPluginScanConfig(config) => self.set_scan_config(c, config),
            AppRequest::ImportPluginPaths { kind, paths } => {
                self.queue_plugin_scan(c, PluginScanWork::Import { kind, paths });
            }
            AppRequest::ImportMedia { node, paths } => {
                self.queue_media_import(c, pool, node, paths);
            }
            AppRequest::MediaTransport { node, action } => self.media_transport(c, node, action),
            AppRequest::CancelPluginScan => self.cancel_plugin_scan(c),
            AppRequest::RetryPluginModule { module } => {
                self.queue_plugin_scan(
                    c,
                    PluginScanWork::Scan(plugins::PluginScanMode::Retry(module)),
                );
            }
            AppRequest::ScanPlugins { force } => self.queue_plugin_scan(
                c,
                PluginScanWork::Scan(if force {
                    plugins::PluginScanMode::Force
                } else {
                    plugins::PluginScanMode::Incremental
                }),
            ),
            #[cfg(windows)]
            AppRequest::WriteVadApplication(request) => {
                self.write_vad_application(c, request);
            }
            #[cfg(not(windows))]
            AppRequest::WriteVadApplication(_) => {}
            AppRequest::MoveVadApplication(request) => {
                #[cfg(windows)]
                self.move_vad_application(c, request);
                #[cfg(not(windows))]
                c.record_vad_move_failure(request, VadApplicationMoveFailure::Unsupported);
            }
            AppRequest::SetVadApplicationMonitoring(devices) => {
                #[cfg(windows)]
                c.set_vad_application_monitoring(devices);
                #[cfg(not(windows))]
                let _ = devices;
            }
            #[cfg(windows)]
            AppRequest::ResetVadApplicationClip {
                device,
                endpoint,
                generation,
                instances,
            } => {
                self.reset_vad_application_clip(c, device, endpoint, generation, instances);
            }
            #[cfg(not(windows))]
            AppRequest::ResetVadApplicationClip { .. } => {}
            AppRequest::Start(spec) => {
                self.cancel_startup_automation();
                self.auto_apply_deadline = None;
                let mut settings = c.audio_settings.clone();
                let Ok(block_frames) = u32::try_from(spec.max_block_frames) else {
                    c.graph
                        .record_error("processing block size is out of range");
                    return;
                };
                settings.processing.block_frames = block_frames;
                if let Err(error) = settings.validate() {
                    c.graph.record_error(error);
                    return;
                }
                if let Err(error) = c.graph.configure_session(&spec) {
                    c.graph.record_error(error);
                } else if c.core.managed_desired(spec).is_ok() {
                    c.audio_settings = settings;
                    self.apply_configuration = Some((c.audio_settings.clone(), c.latency_profile));
                    self.apply = true;
                }
            }
            AppRequest::ApplyGraph => {
                self.retry_failed_streams = true;
                self.cancel_startup_automation();
                self.auto_apply_deadline = None;
                self.apply_configuration = Some((c.audio_settings.clone(), c.latency_profile));
                self.apply = true;
            }
            AppRequest::ReplaceGraph { graph, nodes } => match c.graph.replace(graph, nodes) {
                Ok(()) => self.reset_document(c),
                Err(error) => c.graph.record_error(error),
            },
            AppRequest::EditGraph(edit) => {
                let values = graph::edit_parameter_values(&edit);
                let edited_strip = match &edit {
                    GraphEdit::SetMixer { node, .. } | GraphEdit::SetStripGain { node, .. } => {
                        Some(*node)
                    }
                    _ => None,
                };
                let eq_parameter_node = match &edit {
                    GraphEdit::SetEqPoint { node, .. }
                    | GraphEdit::SetBuiltinParameter {
                        node,
                        parameter:
                            crate::service::BuiltinParameter::EqFrequency(_)
                            | crate::service::BuiltinParameter::EqGain(_)
                            | crate::service::BuiltinParameter::EqQ(_),
                        ..
                    } => Some(*node),
                    _ => None,
                };
                if let Ok(structural) = c.graph.edit(edit) {
                    // The old plan may lack a new EQ slot or still own a reused ID.
                    let eq_preparing = eq_parameter_node
                        .is_some_and(|node| c.graph.snapshot_ref().preparing_nodes.contains(&node));
                    if !eq_preparing {
                        for (target, value) in values {
                            self.submit_parameter(c, target, value);
                        }
                    }
                    if let Some(node) = edited_strip {
                        self.sync_effective_strip_parameters(c, node);
                    }
                    if structural || eq_preparing {
                        self.auto_apply_deadline = Some(Instant::now() + super::AUTO_APPLY_DELAY);
                    }
                }
            }
            // A restored candidate is a structural change riding the same
            // trailing debounce as structural edits, so bursts of undo steps
            // coalesce into one atomic plan swap.
            AppRequest::UndoGraph | AppRequest::RedoGraph => {
                let back = matches!(request, AppRequest::UndoGraph);
                let stepped = if back { c.graph.undo() } else { c.graph.redo() };
                if stepped {
                    self.auto_apply_deadline = Some(Instant::now() + super::AUTO_APPLY_DELAY);
                }
            }
            AppRequest::SetGainPan { gain, pan } => {
                if model::valid_gain_pan(gain, pan) {
                    if let Some((gain_node, pan_node)) = c.graph.gain_pan_nodes() {
                        for edit in [
                            GraphEdit::SetGain {
                                node: gain_node,
                                gain,
                            },
                            GraphEdit::SetPan {
                                node: pan_node,
                                pan,
                            },
                        ] {
                            let values = graph::edit_parameter_values(&edit);
                            if c.graph.edit(edit).is_ok() {
                                for (target, value) in values {
                                    self.submit_parameter(c, target, value);
                                }
                            }
                        }
                        c.core.update_gain_pan(gain, pan);
                    } else if let Some((sink, state)) = c
                        .graph
                        .snapshot_ref()
                        .node_of_kind(moiren_core::graph::NodeKind::Sink)
                        .map(|(node, state)| (node.id(), state.mixer))
                    {
                        let edit = GraphEdit::SetMixer {
                            node: sink,
                            state: MixerState {
                                gain,
                                balance: pan,
                                ..state
                            },
                        };
                        let values = graph::edit_parameter_values(&edit);
                        if c.graph.edit(edit).is_ok() {
                            for (target, value) in values {
                                self.submit_parameter(c, target, value);
                            }
                            self.sync_effective_strip_parameters(c, sink);
                        }
                        c.core.update_gain_pan(gain, pan);
                    }
                }
            }
            AppRequest::SetRecordingPreviewDirectory(directory) => {
                c.recordings.set_preview_directory(directory);
            }
            AppRequest::StartRecording {
                node,
                directory,
                format,
                mp3,
                flac,
            } => self.start_recording(c, node, directory, format, mp3, flac),
            AppRequest::PauseRecording { node } => self.pause_recording(c, node),
            AppRequest::ResumeRecording { node } => self.resume_recording(c, node),
            AppRequest::StopRecording { node } => self.stop_recording(c, node),
            AppRequest::OpenPluginEditor(node) => {
                if let Some(host) = &self.plugin_ui_host {
                    let title = c
                        .graph
                        .snapshot_ref()
                        .node(node)
                        .map(|entry| entry.label.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Plugin".to_owned());
                    let _ = host.open_editor(node, title);
                    c.plugin_live = host.live_statuses();
                }
            }
            AppRequest::ClosePluginEditor(node) => {
                if let Some(host) = &self.plugin_ui_host {
                    host.close_editor(node);
                    c.plugin_live = host.live_statuses();
                }
            }
            AppRequest::CloseAllPluginEditors => {
                if let Some(host) = &self.plugin_ui_host {
                    host.close_all_editors();
                    c.plugin_live = host.live_statuses();
                }
            }
            AppRequest::FlushPluginStates => {
                let host = self.plugin_ui_host.clone();
                if let Some(host) = host {
                    for (node, state) in host.flush_all_states() {
                        self.checkpoint_plugin_state_if_live(c, node, &state);
                    }
                    self.flush_pending_plugin_checkpoints(c);
                    c.plugin_live = host.live_statuses();
                }
            }
        }
        #[cfg(windows)]
        c.cancel_stale_vad_moves();
    }
    fn poll(&mut self, c: &mut ServiceContext, pool: &mut JobPool, budget: RoundBudget) {
        self.poll_completions(c, budget);
        self.poll_catalog(pool);
        self.poll_plugin_scan(c, pool);
        self.poll_media_imports(c, pool);
        // Console analysis follows the imports: another single-slot lane
        // polled once per round, reading only settled candidate state.
        self.poll_media_analysis(c, pool);
        if let Some(deadline) = self.auto_apply_deadline
            && deadline <= Instant::now()
        {
            self.auto_apply_deadline = None;
            self.apply_configuration
                .get_or_insert_with(|| (c.audio_settings.clone(), c.latency_profile));
            self.apply = true;
        }
        if self.apply {
            self.apply(c);
        }
        if let Some(owner) = self.owner.as_ref() {
            let snapshot = owner.observer.read();
            self.poll_observations(c, &snapshot, owner.generation);
            self.poll_execution(c, &snapshot);
            self.poll_recording_rebinds(c, &snapshot);
            self.poll_playback_rebinds(c, &snapshot);
            self.poll_edits(c);
            self.poll_parameters(c);
            self.pump_parameters(c, budget);
            self.finish_apply_confirmation(c, &snapshot);
            self.poll_plugin_init_faults(c, &snapshot);
            self.poll_dynamics_observations(c, &snapshot);
            self.poll_meters(c);
        }
        self.poll_exports(c, pool);
        // Recording workers finalize on their own threads; this folds their
        // statuses into the domain and queues terminal sessions for cleanup.
        self.poll_recordings(c);
        // Playback workers decode on their own threads; this folds their
        // statuses into the media lines and retires sessions whose nodes
        // are gone.
        self.poll_playback(c);
        // One catalog reconciliation per poll, after every input it reads has
        // settled: the second of the former two calls ran after `poll_exports`
        // and saw the same resource/name evidence, so a single trailing call
        // lands on the identical end-of-poll catalog state.
        catalog::update_vad_catalog(c);
        #[cfg(windows)]
        if !self.exiting {
            self.poll_vad_sessions(c);
        }
        let host = self.plugin_ui_host.clone();
        if let Some(host) = host {
            for (node, state) in host.drain_dirty_checkpoints() {
                self.checkpoint_plugin_state_if_live(c, node, &state);
            }
            self.flush_pending_plugin_checkpoints(c);
            let live = host.live_statuses();
            if c.plugin_live != live {
                c.plugin_live = live;
            }
        }
    }
    fn begin_exit(&mut self, c: &mut ServiceContext, _: &mut JobPool) {
        self.exiting = true;
        if let Some(host) = &self.plugin_ui_host {
            host.close_all_editors();
            c.plugin_live = host.live_statuses();
        }
        self.cancel_plugin_scan(c);
        self.apply = false;
        self.retry_failed_streams = false;
        self.apply_configuration = None;
        self.auto_apply_deadline = None;
        #[cfg(windows)]
        {
            self.vad_session_worker = None;
            c.vad_sessions = None;
        }
        self.retire(c);
    }
    fn is_drained(&self) -> bool {
        self.auto_apply_deadline.is_none()
            && self.owner.is_none()
            && self.recording_sessions.is_empty()
            && self.playback_sessions.is_empty()
            && self.cleaning == 0
            && !self.catalog.is_running()
            && self.plugin_scan.is_drained()
            && self.exports_runtime.is_drained()
            && self
                .completions
                .as_ref()
                .is_none_or(|q| q.outstanding() == 0)
    }
}

impl ManagedDriver {
    /// Applies a GUI-originated plugin checkpoint only when it belongs to the
    /// live owner (same document, same plugin revisions as the candidate) and
    /// the node is not mid-preparation. Shared by the dirty-checkpoint poll and
    /// the explicit save-time flush so neither path can cross documents. A
    /// checkpoint for a preparing node whose revision already matches is held
    /// until the preparation clears instead of being dropped.
    fn checkpoint_plugin_state_if_live(
        &mut self,
        c: &mut ServiceContext,
        node: NodeId,
        state: &[u8],
    ) -> bool {
        let (same_revision, preparing) = {
            let snap = c.graph.snapshot_ref();
            let Some(owner) = self.owner.as_ref() else {
                return false;
            };
            if owner.document != self.document || !snap.plugin_revisions.contains_key(&node) {
                return false;
            }
            (
                owner.plugin_revisions.get(&node).copied()
                    == snap.plugin_revisions.get(&node).copied(),
                snap.preparing_nodes.contains(&node),
            )
        };
        if !same_revision {
            self.pending_plugin_checkpoints.remove(&node);
            return false;
        }
        if preparing {
            self.pending_plugin_checkpoints.insert(node, state.to_vec());
            return false;
        }
        self.pending_plugin_checkpoints.remove(&node);
        c.graph.checkpoint_plugin_state(node, state.to_vec())
    }

    /// Applies checkpoints held while their node was preparing, once the engine
    /// has confirmed the same plugin revision and `preparing_nodes` cleared.
    /// A revision or owner/document change makes the held bytes stale.
    fn flush_pending_plugin_checkpoints(&mut self, c: &mut ServiceContext) {
        enum Ready {
            Apply,
            Keep,
            Drop,
        }
        let nodes: Vec<NodeId> = self.pending_plugin_checkpoints.keys().copied().collect();
        for node in nodes {
            let ready = {
                let snap = c.graph.snapshot_ref();
                match self.owner.as_ref() {
                    Some(owner)
                        if owner.document == self.document
                            && snap.plugin_revisions.contains_key(&node)
                            && owner.plugin_revisions.get(&node).copied()
                                == snap.plugin_revisions.get(&node).copied() =>
                    {
                        if snap.preparing_nodes.contains(&node) {
                            Ready::Keep
                        } else {
                            Ready::Apply
                        }
                    }
                    _ => Ready::Drop,
                }
            };
            match ready {
                Ready::Apply => {
                    if let Some(bytes) = self.pending_plugin_checkpoints.remove(&node) {
                        c.graph.checkpoint_plugin_state(node, bytes);
                    }
                }
                Ready::Drop => {
                    self.pending_plugin_checkpoints.remove(&node);
                }
                Ready::Keep => {}
            }
        }
    }

    /// Reset document-scoped driver state after `LoadProject` or `ReplaceGraph`
    /// so stale editors, dirty checkpoints, imports, recordings, playbacks, or
    /// debounced auto-apply timers never leak across documents whose `NodeId`s
    /// start over from zero.
    fn reset_document(&mut self, c: &mut ServiceContext) {
        if let Some(host) = &self.plugin_ui_host {
            host.close_all_editors();
            let _ = host.drain_dirty_checkpoints();
            c.plugin_live = host.live_statuses();
        }
        self.exports_runtime.revoke();
        self.cancel_startup_automation();
        self.document = self
            .document
            .checked_add(1)
            .expect("document identity exhausted");
        self.clear_parameters(c);
        self.edits.clear();
        c.graph.clear_pending();
        c.graph.clear_history();
        self.pending_plugin_checkpoints.clear();
        self.media_imports.active = None;
        self.media_imports.pending.clear();
        c.media_imports.clear();
        c.media_import_summary = None;
        let recordings = std::mem::take(&mut self.recording_sessions);
        for (_, recording) in recordings {
            recording.session.close_rebind();
            recording.session.stop();
            self.dispose_recording(c, recording);
        }
        c.recordings.clear();
        let playbacks = std::mem::take(&mut self.playback_sessions);
        for (node, owned) in playbacks {
            owned.session.stop();
            c.media_playback
                .observe(node, MediaPhase::Stopped, 0, None, 0);
            self.dispose_playback(c, owned);
        }
        c.media_playback.sync_graph(c.graph.snapshot_ref());
        self.auto_apply_deadline = None;
        self.apply = false;
        self.retry_failed_streams = false;
        self.apply_configuration = None;
    }

    /// Relay the owner's dynamics observations into the snapshot topics:
    /// the reduction topic identities and the observed effective detector
    /// sources. A replacement document can reuse node IDs while the old
    /// owner runs, so both clear whenever the owner or the execution
    /// departs.
    fn poll_dynamics_observations(&self, c: &mut ServiceContext, snapshot: &host::ProjectSnapshot) {
        if let Some(owner) = self.owner.as_ref()
            && owner.document == self.document
            && snapshot.state.execution == ExecutionState::Running
        {
            c.signals.topics.node_reductions = owner.observer.gain_reduction_sources();
            c.signals.topics.node_effective_sources = owner.observer.effective_sources();
        } else if !c.signals.topics.node_reductions.is_empty()
            || !c.signals.topics.node_effective_sources.is_empty()
        {
            c.signals.topics.node_reductions = Arc::default();
            c.signals.topics.node_effective_sources = Arc::default();
        }
    }

    /// Pump the meter surfaces from the owner's observer: the spectrum
    /// relay, then the level subscription registry.
    fn poll_meters(&mut self, c: &mut ServiceContext) {
        let Some(owner) = self.owner.as_ref() else {
            return;
        };
        if let Some(spectra) = &mut self.spectra {
            spectra.poll(c, &owner.observer);
        }
        if let Some(tone) = c.levels.poll(&owner.observer, &mut c.signals.topics) {
            c.tone_session = tone;
        }
    }
}
