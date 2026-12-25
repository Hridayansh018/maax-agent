//! A browser window that the agent drives: Chrome, Edge or another browser of that
//! family, with a profile of its own, through the DevTools protocol.

use crate::backend::http;
use crate::config;
use crate::media::Picture;
use crate::process::kill_tree;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const ANSWER: Duration = Duration::from_secs(30);
const LOAD: Duration = Duration::from_secs(20);

pub struct Browser {
    child: Child,
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    next: u64,
}

/// Numbers what can be clicked or filled in, and describes the page.
const READ: &str = r#"(() => {
  document.querySelectorAll('[data-maax]').forEach(e => e.removeAttribute('data-maax'));
  const wanted = 'a[href],button,input,textarea,select,summary,[role=button],[role=link],[role=tab],[role=checkbox],[role=menuitem],[contenteditable=true]';
  const seen = e => { const r = e.getBoundingClientRect(), s = getComputedStyle(e);
    return r.width > 1 && r.height > 1 && s.visibility !== 'hidden' && s.display !== 'none'; };
  const items = [];
  for (const e of document.querySelectorAll(wanted)) {
    if (items.length >= 150 || !seen(e) || e.disabled) continue;
    const n = items.length + 1; e.setAttribute('data-maax', n);
    const name = (e.getAttribute('aria-label') || e.innerText || e.placeholder || e.name || e.title || e.value || '')
      .replace(/\s+/g, ' ').trim().slice(0, 90);
    const kind = e.tagName === 'A' ? 'link' : e.tagName === 'INPUT' ? 'input ' + e.type : e.getAttribute('role') || e.tagName.toLowerCase();
    items.push(`[${n}] ${kind}: ${e.type === 'password' ? '(password)' : name}`);
  }
  const text = (document.body ? document.body.innerText : '').replace(/\n{3,}/g, '\n\n').trim();
  return { title: document.title, url: location.href, text: text.slice(0, 9000), cut: text.length > 9000, items };
})()"#;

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

impl Browser {
    pub fn open() -> Result<Self> {
        let profile = config::home()?.join("browser");
        std::fs::create_dir_all(&profile)?;
        let port_file = profile.join("DevToolsActivePort");
        let _ = std::fs::remove_file(&port_file);
        let mut command = Command::new(program()?);
        command
            // Port 0 lets the browser pick a free one, for this PC only.
            .args([
                "--remote-debugging-port=0",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if std::env::var_os("MAAX_HEADLESS").is_some() {
            command.arg("--headless=new");
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().context("cannot start the browser")?;
        match Self::attach(&port_file) {
            Ok(socket) => Ok(Self {
                child,
                socket,
                next: 1,
            }),
            Err(error) => {
                kill_tree(&mut child);
                Err(error)
            }
        }
    }

    fn attach(port_file: &std::path::Path) -> Result<WebSocket<MaybeTlsStream<TcpStream>>> {
        let end = Instant::now() + LOAD;
        loop {
            if let Some(address) = Self::page_address(port_file) {
                let (socket, _) =
                    tungstenite::connect(address).context("cannot reach the browser")?;
                if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
                    stream.set_read_timeout(Some(ANSWER))?;
                }
                return Ok(socket);
            }
            if Instant::now() > end {
                bail!("the browser did not open. Close windows that MaaX opened, and try again");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn page_address(port_file: &std::path::Path) -> Option<String> {
        let text = std::fs::read_to_string(port_file).ok()?;
        let port: u16 = text.lines().next()?.trim().parse().ok()?;
        let list = http(Duration::from_secs(5))
            .get(format!("http://127.0.0.1:{port}/json/list"))
            .call()
            .ok()?
            .body_mut()
            .read_to_string()
            .ok()?;
        let list: Value = serde_json::from_str(&list).ok()?;
        let page = list.as_array()?.iter().find(|p| p["type"] == "page")?;
        Some(page["webSocketDebuggerUrl"].as_str()?.to_string())
    }

    fn ask(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        let message = json!({"id": id, "method": method, "params": params});
        let lost = "the browser window was closed";
        self.socket
            .send(Message::text(message.to_string()))
            .context(lost)?;
        let end = Instant::now() + ANSWER;
        while Instant::now() < end {
            // Events arrive in between.
            let Message::Text(text) = self.socket.read().context(lost)? else {
                continue;
            };
            let answer: Value = serde_json::from_str(text.as_str())?;
            if answer["id"] == id {
                if let Some(problem) = answer["error"]["message"].as_str() {
                    bail!("{problem}");
                }
                return Ok(answer["result"].clone());
            }
        }
        bail!("the browser did not answer")
    }

    fn evaluate(&mut self, script: &str) -> Result<Value> {
        let params = json!({"expression": script, "returnByValue": true, "awaitPromise": true,
            "userGesture": true});
        let answer = self.ask("Runtime.evaluate", params)?;
        if let Some(problem) = answer["exceptionDetails"]["exception"]["description"].as_str() {
            bail!("{}", problem.lines().next().unwrap_or(problem));
        }
        Ok(answer["result"]["value"].clone())
    }

    fn settle(&mut self) {
        std::thread::sleep(Duration::from_millis(500));
        let end = Instant::now() + LOAD;
        while Instant::now() < end {
            // Fails while one page is replaced by the next.
            if self
                .evaluate("document.readyState")
                .is_ok_and(|s| s == "complete")
            {
                std::thread::sleep(Duration::from_millis(300));
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn go(&mut self, url: &str) -> Result<String> {
        let answer = self.ask("Page.navigate", json!({"url": url}))?;
        if let Some(problem) = answer["errorText"].as_str() {
            bail!("the page cannot be opened: {problem}");
        }
        self.settle();
        self.read()
    }

    pub fn address(&mut self) -> Result<String> {
        let address = self.evaluate("location.href")?;
        Ok(address.as_str().unwrap_or("").to_string())
    }

    pub fn read(&mut self) -> Result<String> {
        let page = self.evaluate(READ)?;
        let text = |key: &str| page[key].as_str().unwrap_or("").to_string();
        let items = page["items"].as_array().into_iter().flatten();
        let items: Vec<_> = items.filter_map(|i| i.as_str()).collect();
        let cut = if page["cut"] == true {
            "\n[the rest of the page is left out]"
        } else {
            ""
        };
        Ok(format!(
            "Page: {}\nAddress: {}\n\n{}{cut}\n\nYou can use:\n{}",
            text("title"),
            text("url"),
            text("text"),
            items.join("\n")
        ))
    }

    pub fn click(&mut self, number: u64) -> Result<String> {
        self.evaluate(&format!(
            "(() => {{ const e = document.querySelector('[data-maax=\"{number}\"]');
              if (!e) throw new Error('there is no [{number}]; read the page again');
              e.scrollIntoView({{block: 'center'}}); e.focus(); e.click(); }})()"
        ))?;
        self.settle();
        self.read()
    }

    pub fn fill(&mut self, number: u64, text: &str, enter: bool) -> Result<String> {
        let ready = self.evaluate(&format!(
            "(() => {{ const e = document.querySelector('[data-maax=\"{number}\"]');
              if (!e) throw new Error('there is no [{number}]; read the page again');
              if (e.type === 'password') return 'password';
              e.scrollIntoView({{block: 'center'}}); e.focus();
              if (e.select) e.select(); else if (e.isContentEditable) document.execCommand('selectAll');
              return 'ready'; }})()"
        ))?;
        if ready == "password" {
            bail!("passwords are for the user to type. Ask them to do it in the browser window");
        }
        self.ask("Input.insertText", json!({"text": text}))?;
        if enter {
            for kind in ["keyDown", "keyUp"] {
                self.ask("Input.dispatchKeyEvent", json!({"type": kind, "key": "Enter", "code": "Enter",
                    "windowsVirtualKeyCode": 13, "text": if kind == "keyDown" { "\r" } else { "" }}))?;
            }
            self.settle();
        }
        self.read()
    }

    pub fn look(&mut self) -> Result<Picture> {
        let shot = self.ask(
            "Page.captureScreenshot",
            json!({"format": "jpeg", "quality": 80}),
        )?;
        Picture::from_base64("browser window", shot["data"].as_str().unwrap_or(""))
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // Asking nicely lets it save its profile.
        let close = json!({"id": 0, "method": "Browser.close"}).to_string();
        let _ = self.socket.send(Message::text(close));
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        kill_tree(&mut self.child);
    }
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
}
