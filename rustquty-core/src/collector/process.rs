//! Runs a child process with an optional wall-clock limit. When the limit passes, the whole
//! process tree is stopped, so a runaway test binary does not outlive the scan.

use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// Time between asking the tree to stop and killing it. cargo-nextest takes up to 10 seconds to
/// stop the tests it started.
const GRACE: Duration = Duration::from_secs(12);

pub(super) struct Finished {
    pub success: bool,
    pub timed_out: bool,
    pub elapsed: Duration,
    pub stdout: String,
    pub stderr: String,
}

pub(super) fn run(mut command: Command, limit: Option<Duration>) -> std::io::Result<Finished> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    lead_process_group(&mut command);

    let start = Instant::now();
    let mut child = command.spawn()?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let (status, timed_out) = wait(&mut child, limit)?;
    Ok(Finished {
        success: status.success(),
        timed_out,
        elapsed: start.elapsed(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Read a pipe on its own thread so a chatty child never blocks on a full buffer.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

fn wait(child: &mut Child, limit: Option<Duration>) -> std::io::Result<(ExitStatus, bool)> {
    let Some(limit) = limit else {
        return Ok((child.wait()?, false));
    };
    if let Some(status) = wait_until(child, Instant::now() + limit)? {
        return Ok((status, false));
    }
    signal_tree(child, false);
    if let Some(status) = wait_until(child, Instant::now() + GRACE)? {
        return Ok((status, true));
    }
    signal_tree(child, true);
    let _ = child.kill();
    Ok((child.wait()?, true))
}

fn wait_until(child: &mut Child, deadline: Instant) -> std::io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(unix)]
fn lead_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn lead_process_group(_command: &mut Command) {}

/// The child leads its own process group, so the negative id reaches every descendant.
#[cfg(unix)]
fn signal_tree(child: &Child, force: bool) {
    let signal = if force { "-KILL" } else { "-TERM" };
    let _ = Command::new("kill")
        .arg(signal)
        .arg(format!("-{}", child.id()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
fn signal_tree(child: &Child, _force: bool) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID"])
        .arg(child.id().to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn signal_tree(_child: &Child, _force: bool) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn captures_both_streams_and_the_exit_status() {
        let done = run(shell("echo out; echo err >&2; exit 3"), None).unwrap();
        assert!(!done.success);
        assert!(!done.timed_out);
        assert_eq!(done.stdout, "out\n");
        assert_eq!(done.stderr, "err\n");

        let ok = run(shell("exit 0"), Some(Duration::from_secs(30))).unwrap();
        assert!(ok.success && !ok.timed_out);
    }

    #[test]
    fn a_run_past_its_limit_is_stopped_with_its_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived");
        // The grandchild would write the marker if it outlived the limit.
        let script = format!(
            "echo started; (sleep 2; echo late > '{}') & sleep 30",
            marker.display()
        );
        let done = run(shell(&script), Some(Duration::from_millis(300))).unwrap();
        assert!(done.timed_out);
        assert!(!done.success);
        assert_eq!(done.stdout, "started\n");
        assert!(done.elapsed < Duration::from_secs(5));

        std::thread::sleep(Duration::from_millis(2500));
        assert!(
            !marker.exists(),
            "a descendant kept running after the limit"
        );
    }
}
