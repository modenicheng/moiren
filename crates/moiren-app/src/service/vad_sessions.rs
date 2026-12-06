use super::*;
use moiren_windows_audio::session_mixer::EndpointSessions;
use std::collections::BTreeMap;

pub type SessionSnapshot = Arc<BTreeMap<String, EndpointSessions>>;

impl ServiceContext {
    pub(super) fn session_endpoint(&self, intent: &ExportIntent) -> Option<(&str, [u64; 3])> {
        if !self.exports.available
            || !intent.enabled
            || intent.direction != ExportDirection::Playback
        {
            return None;
        }
        let observed = self.exports.observations.get(&intent.endpoint_id)?;
        if observed.resource != ExportResourceState::Present
            || observed.intent.name != intent.name
            || observed.intent.channels != intent.channels
            || observed.intent.direction != intent.direction
        {
            return None;
        }
        let name = self.exports.windows_names.get(&intent.endpoint_id)?;
        Some((name.mmdevice_id.as_deref()?, name.native_identity))
    }
}

impl super::managed::ManagedDriver {
    pub(super) fn poll_vad_sessions(&mut self, c: &mut ServiceContext) {
        let Some(worker) = self.vad_session_worker.as_ref() else {
            c.vad_sessions = None;
            return;
        };
        let endpoints = c
            .graph
            .snapshot_ref()
            .exports
            .iter()
            .filter(|intent| intent.binding.is_some())
            .filter_map(|intent| c.session_endpoint(intent))
            .map(|(id, native)| (id.to_owned(), native))
            .collect();
        worker.set_endpoints(endpoints);
        c.vad_sessions = Some(worker.snapshot());
    }

    pub(super) fn set_vad_application_volume(
        &self,
        c: &ServiceContext,
        request: VadApplicationVolume,
    ) {
        let VadApplicationVolume {
            node,
            device,
            endpoint,
            generation,
            instances,
            volume,
        } = request;
        let Some(worker) = &self.vad_session_worker else {
            return;
        };
        let graph = c.graph.snapshot_ref();
        let Some(intent) = graph
            .exports
            .iter()
            .find(|intent| intent.endpoint_id == device && intent.binding == Some(node))
        else {
            return;
        };
        let Some((current, native)) = c.session_endpoint(intent) else {
            return;
        };
        if current != endpoint
            || !c
                .vad_sessions
                .as_ref()
                .and_then(|sessions| sessions.get(current))
                .is_some_and(|sessions| {
                    sessions.native_identity == native && sessions.generation == generation
                })
            || !c.exports.observations.get(&device).is_some_and(|obs| {
                obs.intent.binding == Some(node)
                    && obs.active_revision.is_some()
                    && obs.active_revision == graph.active_revision
                    && obs.gate_open
            })
        {
            return;
        }
        if !worker.set_volume(endpoint, generation, instances, volume) {
            log::debug!("VAD audio session volume request was not queued");
        }
    }
}
