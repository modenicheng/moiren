use std::{
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
};

use super::{SharedHostState, UiCommand};

pub(crate) struct StubBackend {
    handle: Option<JoinHandle<()>>,
}

impl StubBackend {
    pub(crate) fn spawn(
        rx: mpsc::Receiver<UiCommand>,
        _shared: Arc<SharedHostState>,
    ) -> Result<((), Self), String> {
        let handle = thread::Builder::new()
            .name("moiren-plugin-ui-stub".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        UiCommand::Instantiate { reply, .. } => {
                            let _ = reply.send(Err(moiren_plugins::PluginError::Init(
                                "native plugin UI host is only supported on Windows".into(),
                            )));
                        }
                        UiCommand::OpenEditor { reply, .. } => {
                            let _ = reply.send(Err(
                                "native plugin UI host is only supported on Windows".into(),
                            ));
                        }
                        UiCommand::FlushAllStates { reply } => {
                            let _ = reply.send(Vec::new());
                        }
                        UiCommand::Shutdown => break,
                        _ => {}
                    }
                }
            })
            .map_err(|e| format!("failed to spawn stub plugin UI thread: {e}"))?;
        Ok((
            (),
            Self {
                handle: Some(handle),
            },
        ))
    }

    pub(crate) fn join(mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
