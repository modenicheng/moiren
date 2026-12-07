use std::{
    env,
    io::{self, Read},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use super::{BUS_ID, LOG_TARGET, PlaybackError, identity};

const ATTACH_TIMEOUT: Duration = Duration::from_secs(6);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Clone)]
pub(super) struct Usbip(PathBuf);

impl Usbip {
    pub(super) fn installed() -> Option<Self> {
        let installed = ["ProgramW6432", "ProgramFiles"]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .map(|root| root.join("USBip/usbip.exe"));
        let path = env::var_os("PATH");
        let on_path = path
            .as_ref()
            .into_iter()
            .flat_map(env::split_paths)
            .map(|root| root.join("usbip.exe"));
        installed
            .chain(on_path)
            .find(|file| file.is_absolute() && file.is_file())
            .map(Self)
    }

    pub(super) fn attach(&self, server: u16, serial: &str) -> Result<u16, PlaybackError> {
        let output = self.run(
            "attach",
            &[
                "--tcp-port",
                &server.to_string(),
                "attach",
                "--remote",
                "127.0.0.1",
                "--bus-id",
                BUS_ID,
                "--serial",
                serial,
                "--once",
                "--terse",
            ],
            ATTACH_TIMEOUT,
        )?;
        identity::attach_port(&output).ok_or(PlaybackError::AttachOutput(output))
    }

    pub(super) fn find_owned_port(
        &self,
        location: &str,
        serial: &str,
        expected: Option<u16>,
    ) -> Result<Option<u16>, PlaybackError> {
        let output = self.run("port", &["port"], CONTROL_TIMEOUT)?;
        identity::owned_port(&output, location, serial, expected).map_err(|detail| {
            PlaybackError::UsbipCommand {
                operation: "port",
                detail: detail.into(),
            }
        })
    }

    pub(super) fn detach(&self, port: u16) -> Result<(), PlaybackError> {
        self.run(
            "detach",
            &["detach", "--port", &port.to_string()],
            CONTROL_TIMEOUT,
        )?;
        Ok(())
    }

    fn run(
        &self,
        operation: &'static str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<String, PlaybackError> {
        let failure = |detail| PlaybackError::UsbipCommand { operation, detail };
        let mut child = Command::new(&self.0)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| failure(format!("could not launch: {error}")))?;
        let deadline = Instant::now() + timeout;

        let result = check_child(&mut child, deadline).map_err(failure);
        if result.is_err()
            && let Ok(None) = child.try_wait()
            && let Err(error) = child.kill()
        {
            log::warn!(target: LOG_TARGET, "could not terminate timed-out usbip {operation}: {error}");
        }
        result
    }
}

fn check_child(child: &mut Child, deadline: Instant) -> Result<String, String> {
    let stdout = drain(child.stdout.take().expect("piped stdout"))
        .map_err(|error| format!("could not read stdout: {error}"))?;
    let stderr = drain(child.stderr.take().expect("piped stderr"))
        .map_err(|error| format!("could not read stderr: {error}"))?;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out waiting for process exit".into());
        }
        thread::sleep(POLL_INTERVAL.min(remaining));
    };
    let read = |pipe: Receiver<io::Result<Vec<u8>>>, name| {
        pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| format!("could not collect {name}: {error}"))?
            .map_err(|error| format!("could not read {name}: {error}"))
    };
    if !status.success() {
        let stderr = read(stderr, "stderr")?;
        let stdout = read(stdout, "stdout")?;
        return Err(format!(
            "{status}; stderr={:?}; stdout={:?}",
            String::from_utf8_lossy(&stderr).trim(),
            String::from_utf8_lossy(&stdout).trim(),
        ));
    }

    let stdout = read(stdout, "stdout")?;
    if stdout.len() > OUTPUT_LIMIT {
        return Err("stdout exceeded the output limit".into());
    }
    String::from_utf8(stdout).map_err(|error| format!("invalid UTF-8 on stdout: {error}"))
}

fn drain(mut pipe: impl Read + Send + 'static) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    let (send, receive) = mpsc::channel();
    // Drain the pipe while the child runs. The control worker will never join
    // a reader that is still waiting for EOF.
    thread::Builder::new()
        .name("moiren-usbip-output".into())
        .spawn(move || {
            let mut output = Vec::new();
            let result = pipe
                .by_ref()
                .take((OUTPUT_LIMIT + 1) as u64)
                .read_to_end(&mut output)
                .and_then(|_| {
                    io::copy(&mut pipe, &mut io::sink())?;
                    Ok(output)
                });
            let _ = send.send(result);
        })?;
    Ok(receive)
}
