//! One browser for MaaX: Chrome, Edge or another browser of that family, hidden,
//! with a profile of its own, driven through the DevTools protocol. The app and
//! every agent share it, and each works in tabs of its own.

pub mod live;
mod tab;
mod wire;

pub use tab::Tab;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const START: Duration = Duration::from_secs(20);
/// Holds the port, so that every part of MaaX finds the same browser.
const PORT_FILE: &str = "maax-port";

fn program() -> Result<PathBuf> {
    if let Some(own) = std::env::var_os("MAAX_BROWSER") {
        return Ok(own.into());
    }
    let mut places: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Some(root) = std::env::var_os(root).map(PathBuf::from) else {
                continue;
            };
            for app in [
                "Google\\Chrome\\Application\\chrome.exe",
                "Microsoft\\Edge\\Application\\msedge.exe",
                "BraveSoftware\\Brave-Browser\\Application\\brave.exe",
            ] {
                places.push(root.join(app));
            }
        }
    } else if cfg!(target_os = "macos") {
        for app in [
            "Google Chrome",
            "Microsoft Edge",
            "Brave Browser",
            "Chromium",
        ] {
            places.push(format!("/Applications/{app}.app/Contents/MacOS/{app}").into());
        }
    } else {
        let names = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "brave-browser",
        ];
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in names {
            places.extend(std::env::split_paths(&path).map(|p| p.join(name)));
        }
    }
    places
        .into_iter()
        .find(|p| p.is_file())
        .context("no Chrome, Edge, Brave or Chromium was found. Set MAAX_BROWSER to your browser")
}

/// The site of an address, for asking whether it may be used.
pub fn site(url: &str) -> Result<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .context("give a full address that starts with https:// or http://")?;
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    // What stands before an @ is not the site.
    let host = host.rsplit('@').next().unwrap_or("").to_lowercase();
    if host.is_empty() {
        bail!("the address has no site");
    }
    Ok(host)
}

/// What someone typed into an address bar: an address, or words to search for.
pub fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    if site(typed).is_ok() {
        return Some(typed.to_string());
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = host.split_once(':').unwrap_or((host, ""));
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-');
    let is_port = port.chars().all(|c| c.is_ascii_digit());
    let local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let ending = name.rsplit('.').next().unwrap_or("");
    let public = name.contains('.')
        && !name.starts_with('.')
        && ending.chars().count() > 1
        && ending.chars().all(char::is_alphabetic);
    if name.chars().all(plain) && is_port && (local || public) {
        let scheme = if local { "http" } else { "https" };
        return Some(format!("{scheme}://{typed}"));
    }
    Some(format!("https://duckduckgo.com/?q={}", wire::encode(typed)))
}

/// The port and the process of the browser this program started.
static MINE: Mutex<Option<(u16, u32)>> = Mutex::new(None);

/// Closes the browser if this program started it. For programs that are about to end
/// at once, without dropping the `Host`.
pub fn close_mine() {
    let mine = MINE.lock().map(|mut mine| mine.take()).unwrap_or_default();
    if let Some((port, process)) = mine {
        ask_to_close(port);
        let end = Instant::now() + Duration::from_secs(3);
        while alive(port) {
            if Instant::now() > end {
                return kill(process);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn ask_to_close(port: u16) {
    if let Ok(mut wire) = wire::Wire::browser(port) {
        // Not waiting for the answer: a busy page can keep it from coming.
        let _ = wire.send("Browser.close", serde_json::json!({}), None);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The browser, while this program is the one that started it.
pub struct Host {
    /// Missing if an earlier MaaX started it and ended without closing it.
    child: Option<Child>,
    process: u32,
    port: u16,
    /// Held as long as this program lives, however it ends.
    _claim: File,
}

/// Whoever holds this file is responsible for the running browser. The system lets go
/// of it when a program ends, so a browser that was left behind can be taken over.
fn claim(profile: &Path) -> Option<File> {
    let mut options = File::options();
    let file = options.create(true).truncate(false).write(true);
    let file = file.open(profile.join("maax-owner")).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// The port of the running browser.
pub fn running(profile: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(profile.join(PORT_FILE)).ok()?;
    let port = text.trim().parse().ok()?;
    version(port).map(|_| port)
}

/// The port of the browser, or the one it will get when it starts.
pub fn port(profile: &Path) -> Result<u16> {
    std::fs::create_dir_all(profile)?;
    let file = profile.join(PORT_FILE);
    let kept = std::fs::read_to_string(&file).ok();
    if let Some(port) = kept.and_then(|t| t.trim().parse().ok())
        && (version(port).is_some() || TcpListener::bind(("127.0.0.1", port)).is_ok())
    {
        return Ok(port);
    }
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    std::fs::write(file, port.to_string())?;
    Ok(port)
}

fn alive(port: u16) -> bool {
    let address = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok()
}

fn version(port: u16) -> Option<Value> {
    let answer = wire::fetch(port, "GET", "/json/version").ok()?;
    answer["webSocketDebuggerUrl"].is_string().then_some(answer)
}

/// Whether the connection still works.
fn version_of(wire: &mut wire::Wire) -> bool {
    wire.ask("Browser.getVersion", serde_json::json!({}), None)
        .is_ok()
}

/// Starts the browser unless it runs already. The caller owns what it started: the
/// browser closes when the `Host` is dropped.
pub fn start(profile: &Path, window: bool) -> Result<Option<Host>> {
    let port = port(profile)?;
    let process_file = profile.join("maax-process");
    if version(port).is_some() {
        let left = std::fs::read_to_string(process_file).ok();
        let left = left.and_then(|t| t.trim().parse().ok());
        let host = left.zip(claim(profile)).map(|(process, claim)| Host {
            child: None,
            process,
            port,
            _claim: claim,
        });
        remember(host.as_ref());
        return Ok(host);
    }
    let mut command = Command::new(program()?);
    command
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1280,900",
        ])
        // For this PC only.
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", profile.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if !window {
        command.arg("--headless=new");
    }
    command.arg("about:blank");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().context("cannot start the browser")?;
    let end = Instant::now() + START;
    loop {
        if version(port).is_some() {
            // Another part of MaaX may have been faster. Then ours has ended.
            let ours = matches!(child.try_wait(), Ok(None));
            let Some(claim) = claim(profile).filter(|_| ours) else {
                return Ok(None);
            };
            std::fs::write(process_file, child.id().to_string())?;
            let host = Host {
                process: child.id(),
                child: Some(child),
                port,
                _claim: claim,
            };
            remember(Some(&host));
            return Ok(Some(host));
        }
        if Instant::now() > end {
            kill_tree(&mut child);
            bail!("the browser did not start. Close browsers that MaaX opened, and try again");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn remember(host: Option<&Host>) {
    if let Some(host) = host
        && let Ok(mut mine) = MINE.lock()
    {
        *mine = Some((host.port, host.process));
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        close_mine();
        if let Some(child) = &mut self.child {
            // It still saves its profile, for example that you signed in somewhere.
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn kill_tree(child: &mut Child) {
    kill(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn kill(process: u32) {
    let pid = process.to_string();
    let mut killer = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid]);
        c
    } else {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut killer, 0x0800_0000);
    let _ = killer.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_real_site() {
        assert_eq!(site("https://Example.com/a?b").unwrap(), "example.com");
        assert_eq!(site("https://google.com@evil.org/x").unwrap(), "evil.org");
        assert_eq!(site("http://localhost:3000").unwrap(), "localhost:3000");
        for bad in [
            "file:///C:/x",
            "javascript:alert(1)",
            "https://",
            "example.com",
        ] {
            assert!(site(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn understands_what_was_typed() {
        for (typed, wanted) in [
            ("example.com/a b", "https://example.com/a b"),
            (" https://x.org ", "https://x.org"),
            ("localhost:3000/x", "http://localhost:3000/x"),
            ("god of war", "https://duckduckgo.com/?q=god%20of%20war"),
            ("what is 3.5", "https://duckduckgo.com/?q=what%20is%203.5"),
            (
                "file:///C:/x",
                "https://duckduckgo.com/?q=file%3A%2F%2F%2FC%3A%2Fx",
            ),
            (
                "javascript:alert(1)",
                "https://duckduckgo.com/?q=javascript%3Aalert%281%29",
            ),
        ] {
            assert_eq!(address(typed).unwrap(), wanted);
        }
        assert_eq!(address("  "), None);
    }
}
