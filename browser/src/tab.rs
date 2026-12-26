//! A tab that an agent works in.

use crate::wire::{Wire, fetch};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const LOAD: Duration = Duration::from_secs(20);
/// How much of a page is read at once: less when what can be clicked follows.
const FIRST: usize = 9_000;
const MORE: usize = 17_000;

/// Numbers what can be clicked or filled in, and describes the page.
const READ: &str = r#"((start, length) => {
  const text = (document.body ? document.body.innerText : '').replace(/\n{3,}/g, '\n\n').trim();
  const page = { title: document.title, url: location.href, all: text.length,
    text: text.slice(start, start + length), items: [] };
  if (start) return page;
  document.querySelectorAll('[data-maax]').forEach(e => e.removeAttribute('data-maax'));
  const wanted = 'a[href],button,input,textarea,select,summary,[role=button],[role=link],[role=tab],[role=checkbox],[role=menuitem],[contenteditable=true]';
  const seen = e => { const r = e.getBoundingClientRect(), s = getComputedStyle(e);
    return r.width > 1 && r.height > 1 && s.visibility !== 'hidden' && s.display !== 'none'; };
  for (const e of document.querySelectorAll(wanted)) {
    if (page.items.length >= 150 || !seen(e) || e.disabled) continue;
    const n = page.items.length + 1; e.setAttribute('data-maax', n);
    const name = (e.getAttribute('aria-label') || e.innerText || e.placeholder || e.name || e.title || e.value || '')
      .replace(/\s+/g, ' ').trim().slice(0, 90);
    const kind = e.tagName === 'A' ? 'link' : e.tagName === 'INPUT' ? 'input ' + e.type : e.getAttribute('role') || e.tagName.toLowerCase();
    page.items.push(`[${n}] ${kind}: ${e.type === 'password' ? '(password)' : name}`);
  }
  return page;
})"#;

pub struct Tab {
    port: u16,
    pub id: String,
    wire: Wire,
}

impl Tab {
    /// Opens a new tab in the running browser.
    pub fn open(port: u16) -> Result<Self> {
        let page = fetch(port, "PUT", "/json/new?about:blank").context("the browser was closed")?;
        Self::attach(port, &page)
    }

    fn attach(port: u16, page: &Value) -> Result<Self> {
        let word = |key: &str| page[key].as_str().context("the browser opened no tab");
        let mut wire = Wire::open(word("webSocketDebuggerUrl")?)?;
        // A message box would stop the page, and nobody may be there to answer it.
        wire.listens = true;
        wire.ask("Page.enable", json!({}), None)?;
        Ok(Self {
            port,
            id: word("id")?.to_string(),
            wire,
        })
    }

    /// Closes message boxes, saying no to questions, and returns what they said.
    fn boxes(&mut self) -> Result<Vec<String>> {
        let mut said = Vec::new();
        while let Some(event) = self.wire.event(Duration::from_millis(1))? {
            if event["method"] == "Page.javascriptDialogOpening" {
                let text = event["params"]["message"].as_str().unwrap_or("");
                said.push(text.chars().take(500).collect());
                let alert = event["params"]["type"] == "alert";
                let answer = json!({"accept": alert});
                self.wire
                    .send("Page.handleJavaScriptDialog", answer, None)?;
            }
        }
        Ok(said)
    }

    /// Waits until the page is complete.
    fn settle(&mut self) -> Result<Vec<String>> {
        std::thread::sleep(Duration::from_millis(500));
        let mut said = self.boxes()?;
        let end = Instant::now() + LOAD;
        while Instant::now() < end {
            // Fails while one page is replaced by the next.
            let state = self.wire.evaluate("document.readyState", None);
            if state.is_ok_and(|s| s == "complete") {
                std::thread::sleep(Duration::from_millis(300));
                break;
            }
            said.extend(self.boxes()?);
            std::thread::sleep(Duration::from_millis(200));
        }
        said.extend(self.boxes()?);
        Ok(said)
    }

    pub fn load(&mut self, url: &str) -> Result<()> {
        crate::site(url)?;
        let answer = self.wire.ask("Page.navigate", json!({"url": url}), None)?;
        if let Some(problem) = answer["errorText"].as_str() {
            bail!("the page cannot be opened: {problem}");
        }
        self.settle().map(drop)
    }

    pub fn go(&mut self, url: &str) -> Result<String> {
        self.load(url)?;
        self.read(0)
    }

    pub fn address(&mut self) -> Result<String> {
        let address = self.wire.evaluate("location.href", None)?;
        Ok(address.as_str().unwrap_or("").to_string())
    }

    /// The page as its scripts have built it.
    pub fn html(&mut self) -> Result<String> {
        let html = self
            .wire
            .evaluate("document.documentElement.outerHTML", None)?;
        Ok(html.as_str().unwrap_or("").to_string())
    }

    /// The text of the page from this character on. At the start of the page, also
    /// what can be used.
    pub fn read(&mut self, start: usize) -> Result<String> {
        let length = if start == 0 { FIRST } else { MORE };
        let page = self
            .wire
            .evaluate(&format!("{READ}({start}, {length})"), None)?;
        let text = |key: &str| page[key].as_str().unwrap_or("").to_string();
        let all = page["all"].as_u64().unwrap_or(0) as usize;
        let mut answer = format!(
            "Page: {}\nAddress: {}\n\n{}",
            text("title"),
            text("url"),
            text("text")
        );
        if start + length < all {
            answer += &format!(
                "\n[Characters {start} to {} of {all}. Read on with browser_read and start {}]",
                start + length,
                start + length
            );
        }
        let items = page["items"].as_array().into_iter().flatten();
        let items: Vec<_> = items.filter_map(|i| i.as_str()).collect();
        if !items.is_empty() {
            answer += &format!("\n\nYou can use:\n{}", items.join("\n"));
        }
        Ok(answer)
    }

    /// After an action: follows a tab that it opened, and reads the page.
    fn after(&mut self) -> Result<String> {
        let said = self.settle()?;
        let targets = self.wire.ask("Target.getTargets", json!({}), None)?;
        let ours = |t: &&Value| t["openerId"] == self.id.as_str() && t["type"] == "page";
        let opened = targets["targetInfos"].as_array().into_iter().flatten();
        if let Some(id) = opened
            .filter(ours)
            .filter_map(|t| t["targetId"].as_str())
            .next_back()
        {
            let list = fetch(self.port, "GET", "/json/list")?;
            let page = list
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["id"] == id);
            if let Some(page) = page {
                // The old tab closes with the old value.
                *self = Self::attach(self.port, page)?;
                self.settle()?;
            }
        }
        let mut text = self.read(0)?;
        for said in said {
            text = format!("[The page showed a message: {said}]\n{text}");
        }
        Ok(text)
    }

    pub fn click(&mut self, number: u64) -> Result<String> {
        // Not at once: a message box would keep the answer from coming.
        self.wire.evaluate(
            &format!(
                "(() => {{ const e = document.querySelector('[data-maax=\"{number}\"]');
                  if (!e) throw new Error('there is no [{number}]; read the page again');
                  e.scrollIntoView({{block: 'center'}}); e.focus(); setTimeout(() => e.click(), 0); }})()"
            ),
            None,
        )?;
        self.after()
    }

    pub fn fill(&mut self, number: u64, text: &str, enter: bool) -> Result<String> {
        let ready = self.wire.evaluate(
            &format!(
                "(() => {{ const e = document.querySelector('[data-maax=\"{number}\"]');
                  if (!e) throw new Error('there is no [{number}]; read the page again');
                  if (e.type === 'password') return 'password';
                  e.scrollIntoView({{block: 'center'}}); e.focus();
                  if (e.tagName === 'SELECT') return 'list';
                  if (e.select) e.select(); else if (e.isContentEditable) document.execCommand('selectAll');
                  return 'ready'; }})()"
            ),
            None,
        )?;
        if ready == "password" {
            bail!("passwords are for the user to type. Ask them to do it on the Browser page");
        }
        if ready == "list" {
            let wanted = json!(text);
            self.wire.evaluate(
                &format!(
                    "(() => {{ const e = document.querySelector('[data-maax=\"{number}\"]');
                      const o = [...e.options].find(o => o.text.trim() === {wanted} || o.value === {wanted});
                      if (!o) throw new Error('choose one of: ' + [...e.options].slice(0, 60).map(o => o.text.trim()).join(', '));
                      e.value = o.value; for (const n of ['input', 'change']) e.dispatchEvent(new Event(n, {{bubbles: true}})); }})()"
                ),
                None,
            )?;
            return self.after();
        }
        self.wire
            .ask("Input.insertText", json!({"text": text}), None)?;
        if enter {
            for kind in ["keyDown", "keyUp"] {
                let key = json!({"type": kind, "key": "Enter", "code": "Enter",
                    "windowsVirtualKeyCode": 13, "text": if kind == "keyDown" { "\r" } else { "" }});
                self.wire.send("Input.dispatchKeyEvent", key, None)?;
            }
            return self.after();
        }
        self.read(0)
    }

    /// A JPEG of what is visible, as Base64.
    pub fn look(&mut self) -> Result<String> {
        let how = json!({"format": "jpeg", "quality": 80});
        let shot = self.wire.ask("Page.captureScreenshot", how, None)?;
        Ok(shot["data"].as_str().unwrap_or("").to_string())
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        let _ = fetch(self.port, "GET", &format!("/json/close/{}", self.id));
    }
}
