//! Runs child processes with a timeout, captured output and hidden API keys.

use anyhow::{Context, Result};
use std::io::{Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub struct Output {
    /// `None` when the process was stopped because it ran out of time.
    pub status: Option<ExitStatus>,
    pub text: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status.is_some_and(|s| s.success())
    }

    pub fn describe(&self) -> String {
        match self.status {
            Some(status) => status.to_string(),
            None => "was stopped before it finished".into(),
        }
    }
}

/// Builds a command for the platform's shell.
pub fn shell(line: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", line]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", line]);
        c
    }
}

pub fn run(command: Command, hidden_vars: &[String], timeout: Duration) -> Result<Output> {
    run_until(command, hidden_vars, timeout, &AtomicBool::new(false))
}

/// The same, but `stop` ends it early.
pub fn run_until(
    mut command: Command,
    hidden_vars: &[String],
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<Output> {
    for var in hidden_vars {
        command.env_remove(var);
    }
    // A file, not a pipe: a leftover grandchild holding a pipe open would hang us.
    let mut log = tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);

    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start '{program}'"))?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(30));
    };

    let mut bytes = Vec::new();
    log.seek(SeekFrom::Start(0))?;
    log.read_to_end(&mut bytes)?;
    Ok(Output {
        status,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

pub fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    let mut killer = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid]);
        c
    } else {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    let _ = killer.stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = child.kill();
    let _ = child.wait();
}

/// An unnamed-in-practice temporary file, removed as soon as the system allows.
fn tempfile() -> Result<std::fs::File> {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "maax-{}-{}-{}.log",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    #[cfg(windows)]
    {
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(&path).context("cannot create a log file")?;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_exit_code() {
        let out = run(shell("echo hello; exit 3"), &[], Duration::from_secs(30)).unwrap();
        assert!(
            out.text.contains("hello"),
            "{} {:?}",
            out.describe(),
            out.text
        );
        assert_eq!(out.status.unwrap().code(), Some(3));
    }

    #[test]
    fn stops_slow_commands() {
        let start = Instant::now();
        let out = run(shell("sleep 30"), &[], Duration::from_secs(1)).unwrap();
        assert!(out.status.is_none());
        assert!(start.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn hides_secret_variables() {
        // An ordinary variable that is always set stands in for a key.
        let line = if cfg!(windows) {
            "echo \"[$env:USERNAME]\""
        } else {
            "echo \"[$HOME]\""
        };
        let var = if cfg!(windows) { "USERNAME" } else { "HOME" };
        let out = run(shell(line), &[var.into()], Duration::from_secs(30)).unwrap();
        assert!(out.text.contains("[]"), "{} {:?}", out.describe(), out.text);
    }
}
