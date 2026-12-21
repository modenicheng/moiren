#[cfg(any(windows, test))]
use super::{ApplicationSession, EndpointSessions, SessionRowKind};
#[cfg(any(windows, test))]
use std::collections::BTreeMap;
#[cfg(any(windows, test))]
use std::path::Path;

#[cfg(any(windows, test))]
impl EndpointSessions {
    pub(super) fn permits(&self, generation: u64, sorted_instances: &[String]) -> bool {
        self.error.is_none()
            && self.generation == generation
            && self
                .rows
                .iter()
                .any(|row| row.instances == sorted_instances)
    }

    pub(super) fn same_membership(&self, rows: &[ApplicationSession]) -> bool {
        self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(rows)
                .all(|(a, b)| a.key == b.key && a.kind == b.kind && a.instances == b.instances)
    }
}

#[cfg(any(windows, test))]
pub(super) struct ObservedSession<'a> {
    pub(super) kind: SessionRowKind,
    pub(super) application: Option<&'a Path>,
    pub(super) movable: bool,
    pub(super) name: Option<&'a str>,
    pub(super) active: bool,
    pub(super) volume: Option<f32>,
    pub(super) mute: Option<bool>,
}

#[cfg(any(windows, test))]
pub(super) fn group_sessions(
    sessions: BTreeMap<&str, ObservedSession<'_>>,
) -> Vec<ApplicationSession> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (instance, session) in sessions {
        let key = match (session.kind, session.application) {
            (SessionRowKind::Application, Some(path)) => {
                format!("application:{}", path.display())
            }
            _ => format!("instance:{instance}"),
        };
        groups.entry(key).or_default().push((instance, session));
    }
    groups
        .into_iter()
        .map(|(key, sessions)| {
            let first = sessions.iter().find_map(|(_, session)| session.volume);
            let mixed = sessions
                .iter()
                .filter_map(|(_, session)| session.volume)
                .any(|volume| Some(volume) != first);
            let complete = sessions.iter().all(|(_, session)| session.volume.is_some());
            ApplicationSession {
                key,
                kind: sessions[0].1.kind,
                name: sessions
                    .iter()
                    .find_map(|(_, session)| session.name.map(str::to_owned)),
                icon: None,
                instances: sessions.iter().map(|(id, _)| (*id).to_owned()).collect(),
                active: sessions.iter().any(|(_, session)| session.active),
                can_move: sessions.iter().any(|(_, session)| session.active)
                    && sessions
                        .iter()
                        .filter(|(_, session)| session.active)
                        .all(|(_, session)| session.movable),
                meter: None,
                volume: if complete && !mixed { first } else { None },
                mixed,
                muted: sessions
                    .iter()
                    .all(|(_, session)| session.mute == Some(true)),
            }
        })
        .collect()
}

#[cfg(any(windows, test))]
pub(super) fn valid_scalar(volume: f32) -> bool {
    (0.0..=1.0).contains(&volume)
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Admission {
    pub(super) token: [u64; 3],
    pub(super) serial: u64,
}

#[cfg(any(windows, test))]
#[derive(Default)]
pub(super) struct Targets {
    pub(super) admitted: BTreeMap<String, Admission>,
    pub(super) serial: u64,
}

#[cfg(any(windows, test))]
impl Targets {
    pub(super) fn replace(
        &mut self,
        endpoints: Vec<(String, [u64; 3])>,
    ) -> BTreeMap<String, Admission> {
        let previous = std::mem::take(&mut self.admitted);
        for (id, token) in endpoints.into_iter().collect::<BTreeMap<_, _>>() {
            let admission = match previous.get(&id) {
                Some(previous) if previous.token == token => *previous,
                _ => {
                    self.serial += 1;
                    Admission {
                        token,
                        serial: self.serial,
                    }
                }
            };
            self.admitted.insert(id, admission);
        }
        previous
    }
}
