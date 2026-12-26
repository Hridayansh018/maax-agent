//! A live view of the browser, for showing it in a window and using it there.
//! Everything runs on a thread of its own: orders go in, and the state comes out.

use crate::wire::Wire;
use crate::{Host, address, start};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the page must stand still before it is drawn sharply.
const STILL: Duration = Duration::from_millis(120);

/// Keys that were held down: 1 Alt, 2 Ctrl, 4 Meta, 8 Shift.
pub type Held = u8;

#[derive(Debug, Clone)]
pub enum Order {
    /// Draw the page, or stop drawing it while nobody looks.
    Watch(bool),
    /// The size of the view, and how many dots make a point of it.
    Size(u32, u32, f32),
    /// An address, or words to search for.
    Go(String),
    Back,
    Forward,
    Reload,
    Stop,
    New(Option<String>),
    Show(String),
    Close(String),
    Move(f32, f32, Held, bool),
    /// Where, how many clicks, and whether the button goes down.
    Press(f32, f32, Held, i64, bool),
    Wheel(f32, f32, f32, f32, Held),
    /// A key by its name and Windows code.
    Key(&'static str, u32, Held, bool),
    Text(String),
    /// Copies what is selected, and removes it when `true`.
    Copy(bool),
    /// Chooses from the list that was opened.
    Choose(Option<usize>),
    /// Answers a message box.
    Answer(bool, String),
}

/// One picture of the page.
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Red, green and blue for every dot.
    pub rgb: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub id: String,
    pub title: String,
    pub url: String,
}

/// A drop-down list. The browser draws those outside of the page, so we show it.
#[derive(Clone, Debug)]
pub struct Choices {
    pub x: f32,
    pub y: f32,
    pub names: Vec<String>,
    pub chosen: usize,
}

#[derive(Clone, Debug)]
pub struct Message {
    /// alert, confirm, prompt or beforeunload.
    pub kind: String,
    pub text: String,
    pub answer: String,
}

#[derive(Default)]
pub struct State {
    /// The browser runs. Before that, neither this nor `problem` is set.
    pub ready: bool,
    pub problem: Option<String>,
    pub frame: Option<Arc<Frame>>,
    pub tabs: Vec<Page>,
    pub current: Option<String>,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    pub choices: Option<Choices>,
    pub message: Option<Message>,
    /// For the clipboard.
    pub copied: Option<String>,
    /// Something the user should know, such as a refused download.
    pub note: Option<String>,
}

pub struct Live {
    orders: Sender<Order>,
    state: Arc<Mutex<State>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Live {
    /// Starts the browser if needed. `wake` is called whenever something changed.
    pub fn open(profile: &Path, wake: impl Fn() + Send + 'static) -> Self {
        let (orders, queue) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let (profile, shared) = (profile.to_path_buf(), state.clone());
        let thread = std::thread::spawn(move || {
            let result = start(&profile, false).and_then(|host| {
                let port = crate::running(&profile).context("the browser was closed")?;
                let mut view = View::new(host, port, shared.clone(), wake)?;
                let ended = view.run(&queue);
                (view.wake)();
                ended
            });
            let mut state = lock(&shared);
            state.ready = false;
            state.frame = None;
            if let Err(error) = result {
                state.problem = Some(format!("{error:#}"));
            }
        });
        Self {
            orders,
            state,
            thread: Some(thread),
        }
    }

    pub fn order(&self, order: Order) {
        // Nobody listens after the browser was closed, which the state tells.
        let _ = self.orders.send(order);
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The browser was closed, or never started.
    pub fn over(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // Ends the thread, which closes the browser if it is ours.
        self.orders = channel().0;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|broken| broken.into_inner())
}

struct View<W: Fn()> {
    wire: Wire,
    state: Arc<Mutex<State>>,
    wake: W,
    /// The connection to the tab that is shown.
    session: Option<String>,
    watching: bool,
    size: (u32, u32, f32),
    /// The last picture as it came. The browser sends some twice.
    last: String,
    /// When to replace the picture by a sharp one. The stream has only one dot for
    /// each point, however many the screen has.
    sharpen: Option<Instant>,
    /// Dropped last, after the connection.
    _host: Option<Host>,
}

impl<W: Fn()> View<W> {
    fn new(host: Option<Host>, port: u16, state: Arc<Mutex<State>>, wake: W) -> Result<Self> {
        let mut wire = Wire::browser(port)?;
        wire.listens = true;
        let refuse = json!({"behavior": "deny", "eventsEnabled": true});
        wire.ask("Browser.setDownloadBehavior", refuse, None)?;
        wire.ask("Target.setDiscoverTargets", json!({"discover": true}), None)?;
        let mut view = Self {
            wire,
            state,
            wake,
            session: None,
            watching: false,
            size: (1000, 700, 1.0),
            last: String::new(),
            sharpen: None,
            _host: host,
        };
        view.tabs()?;
        lock(&view.state).ready = true;
        (view.wake)();
        Ok(view)
    }

    fn run(&mut self, orders: &Receiver<Order>) -> Result<()> {
        loop {
            loop {
                match orders.try_recv() {
                    // A page that is being replaced refuses some orders.
                    Ok(order) => {
                        if let Err(error) = self.obey(order) {
                            self.check(error)?;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if self.sharpen.is_some_and(|at| Instant::now() >= at) {
                self.sharpen = None;
                let how = json!({"format": "jpeg", "quality": 92});
                match self.page("Page.captureScreenshot", how) {
                    Ok(shot) => self.picture(shot["data"].as_str().unwrap_or(""))?,
                    Err(error) => self.check(error)?,
                }
            }
            if let Some(event) = self.wire.event(Duration::from_millis(8))?
                && let Err(error) = self.hear(&event)
            {
                self.check(error)?;
            }
        }
    }

    fn picture(&self, data: &str) -> Result<()> {
        let data = decode(data).context("no picture")?;
        let picture = image::load_from_memory(&data)?.into_rgb8();
        let frame = Frame {
            width: picture.width() as usize,
            height: picture.height() as usize,
            rgb: picture.into_raw(),
        };
        self.change(|state| state.frame = Some(Arc::new(frame)));
        Ok(())
    }

    /// Only a lost connection ends the view.
    fn check(&mut self, error: anyhow::Error) -> Result<()> {
        match crate::version_of(&mut self.wire) {
            true => Ok(()),
            false => Err(error),
        }
    }

    fn page(&mut self, method: &str, params: Value) -> Result<Value> {
        let session = self.session.clone().context("no tab is open")?;
        self.wire.ask(method, params, Some(&session))
    }

    /// Without waiting for the answer.
    fn tell(&mut self, method: &str, params: Value) -> Result<()> {
        let session = self.session.clone().context("no tab is open")?;
        self.wire.send(method, params, Some(&session)).map(drop)
    }

    fn evaluate(&mut self, script: &str) -> Result<Value> {
        let session = self.session.clone().context("no tab is open")?;
        self.wire.evaluate(script, Some(&session))
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        (self.wake)();
    }

    fn tabs(&mut self) -> Result<()> {
        let targets = self.wire.ask("Target.getTargets", json!({}), None)?;
        let pages = targets["targetInfos"].as_array().into_iter().flatten();
        let pages = pages.filter(|t| t["type"] == "page").map(|t| {
            let word = |key: &str| t[key].as_str().unwrap_or("").to_string();
            Page {
                id: word("targetId"),
                title: word("title"),
                url: word("url"),
            }
        });
        let pages: Vec<_> = pages
            .filter(|p| !p.url.starts_with("chrome") && !p.url.starts_with("devtools"))
            .collect();
        let gone = {
            let mut state = lock(&self.state);
            // New ones go last, and the others keep their place.
            let old = std::mem::take(&mut state.tabs);
            let (mut kept, mut new) = (Vec::new(), Vec::new());
            for page in pages {
                match old.iter().position(|o| o.id == page.id) {
                    Some(at) => kept.push((at, page)),
                    None => new.push(page),
                }
            }
            kept.sort_by_key(|(at, _)| *at);
            state.tabs = kept.into_iter().map(|(_, page)| page).chain(new).collect();
            let shown = |id: &String| state.tabs.iter().any(|t| t.id == *id);
            !state.current.as_ref().is_some_and(shown)
        };
        if gone {
            self.leave();
            let next = lock(&self.state).tabs.last().map(|t| t.id.clone());
            if let Some(next) = next {
                self.show(&next)?;
            }
        }
        (self.wake)();
        Ok(())
    }

    /// Lets go of the tab, so that an agent sees it in its usual size again.
    fn leave(&mut self) {
        self.last.clear();
        self.sharpen = None;
        if let Some(session) = self.session.take() {
            let quit = json!({"sessionId": session});
            let _ = self.wire.send("Target.detachFromTarget", quit, None);
        }
        let mut state = lock(&self.state);
        state.current = None;
        state.frame = None;
        state.choices = None;
        state.message = None;
        state.loading = false;
    }

    fn show(&mut self, id: &str) -> Result<()> {
        if lock(&self.state).current.as_deref() == Some(id) {
            return Ok(());
        }
        self.leave();
        let how = json!({"targetId": id, "flatten": true});
        let answer = self.wire.ask("Target.attachToTarget", how, None)?;
        self.session = answer["sessionId"].as_str().map(String::from);
        lock(&self.state).current = Some(id.to_string());
        self.tell("Page.enable", json!({}))?;
        self.tell("Page.bringToFront", json!({}))?;
        self.tell(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
        )?;
        self.draw()?;
        self.history()
    }

    /// Asks for pictures in the size of the view, or for none.
    fn draw(&mut self) -> Result<()> {
        if self.session.is_none() {
            return Ok(());
        }
        self.last.clear();
        self.tell("Page.stopScreencast", json!({}))?;
        if !self.watching {
            return self.tell("Emulation.clearDeviceMetricsOverride", json!({}));
        }
        let (width, height, scale) = self.size;
        self.tell(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": scale, "mobile": false}),
        )?;
        self.tell(
            "Page.startScreencast",
            json!({"format": "jpeg", "quality": 85, "maxWidth": width, "maxHeight": height,
                "everyNthFrame": 1}),
        )
    }

    fn history(&mut self) -> Result<()> {
        let list = self.page("Page.getNavigationHistory", json!({}))?;
        let at = list["currentIndex"].as_u64().unwrap_or(0) as usize;
        let all = list["entries"].as_array().map_or(0, Vec::len);
        self.change(|state| {
            state.back = at > 0;
            state.forward = at + 1 < all;
        });
        Ok(())
    }

    fn step(&mut self, by: i64) -> Result<()> {
        let list = self.page("Page.getNavigationHistory", json!({}))?;
        let to = list["currentIndex"].as_i64().unwrap_or(0) + by;
        let Some(entry) = usize::try_from(to)
            .ok()
            .and_then(|i| list["entries"].get(i))
        else {
            return Ok(());
        };
        let to = json!({"entryId": entry["id"]});
        self.tell("Page.navigateToHistoryEntry", to)
    }

    fn obey(&mut self, order: Order) -> Result<()> {
        match order {
            Order::Watch(on) => {
                if self.watching != on {
                    self.watching = on;
                    self.draw()?;
                }
                Ok(())
            }
            Order::Size(width, height, scale) => {
                let size = (width.max(50), height.max(50), scale);
                if self.size != size {
                    self.size = size;
                    self.draw()?;
                }
                Ok(())
            }
            Order::Go(typed) => {
                let Some(url) = address(&typed) else {
                    return Ok(());
                };
                if self.session.is_none() {
                    return self.obey(Order::New(Some(url)));
                }
                self.change(|state| {
                    state.loading = true;
                    state.note = None;
                });
                // The page reports problems itself, with the browser's own words.
                self.tell("Page.navigate", json!({"url": url}))
            }
            Order::Back => self.step(-1),
            Order::Forward => self.step(1),
            Order::Reload => self.tell("Page.reload", json!({})),
            Order::Stop => self.tell("Page.stopLoading", json!({})),
            Order::New(url) => {
                let url = url.as_deref().and_then(address);
                let url = url.unwrap_or("about:blank".into());
                let made = self
                    .wire
                    .ask("Target.createTarget", json!({"url": url}), None)?;
                self.tabs()?;
                self.show(made["targetId"].as_str().unwrap_or(""))?;
                (self.wake)();
                Ok(())
            }
            Order::Show(id) => {
                self.show(&id)?;
                (self.wake)();
                Ok(())
            }
            Order::Close(id) => {
                // Without any tab, the browser itself would end.
                if lock(&self.state).tabs.len() < 2 {
                    let blank = json!({"url": "about:blank"});
                    self.wire.ask("Target.createTarget", blank, None)?;
                }
                let close = json!({"targetId": id});
                self.wire.ask("Target.closeTarget", close, None)?;
                self.tabs()
            }
            Order::Move(x, y, held, down) => self.tell(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y, "modifiers": held,
                    "button": if down { "left" } else { "none" }, "buttons": u8::from(down)}),
            ),
            Order::Press(x, y, held, clicks, down) => {
                if down && self.opens_list(x, y)? {
                    return Ok(());
                }
                self.tell(
                    "Input.dispatchMouseEvent",
                    json!({"type": if down { "mousePressed" } else { "mouseReleased" },
                        "x": x, "y": y, "modifiers": held, "button": "left",
                        "buttons": u8::from(down), "clickCount": clicks}),
                )
            }
            Order::Wheel(x, y, dx, dy, held) => self.tell(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "modifiers": held,
                    "deltaX": dx, "deltaY": dy}),
            ),
            Order::Key(name, code, held, down) => self.key(name, code, held, down),
            Order::Text(text) => {
                let mut letters = text.chars();
                match (letters.next(), letters.next()) {
                    // Pages that listen for keys hear single letters.
                    (Some(letter), None) => {
                        let key = json!({"type": "keyDown", "text": text, "key": text,
                            "windowsVirtualKeyCode": code_of(letter)});
                        self.tell("Input.dispatchKeyEvent", key)?;
                        let key = json!({"type": "keyUp", "key": text,
                            "windowsVirtualKeyCode": code_of(letter)});
                        self.tell("Input.dispatchKeyEvent", key)
                    }
                    _ => self.tell("Input.insertText", json!({"text": text})),
                }
            }
            Order::Copy(remove) => {
                let text = self.evaluate(SELECTED)?;
                let text = text.as_str().unwrap_or("").to_string();
                if remove && !text.is_empty() {
                    self.key("Delete", 46, 0, true)?;
                }
                self.change(|state| state.copied = Some(text).filter(|t| !t.is_empty()));
                Ok(())
            }
            Order::Choose(at) => {
                self.change(|state| state.choices = None);
                if let Some(at) = at {
                    self.evaluate(&format!(
                        "(() => {{ const e = window.__maaxList; if (!e) return; e.selectedIndex = {at};
                          for (const n of ['input', 'change']) e.dispatchEvent(new Event(n, {{bubbles: true}})); }})()"
                    ))?;
                }
                Ok(())
            }
            Order::Answer(yes, text) => {
                self.change(|state| state.message = None);
                let answer = json!({"accept": yes, "promptText": text});
                self.tell("Page.handleJavaScriptDialog", answer)
            }
        }
    }

    fn key(&mut self, name: &str, code: u32, held: Held, down: bool) -> Result<()> {
        let mut key = json!({"type": if down { "rawKeyDown" } else { "keyUp" }, "key": name,
            "code": name, "windowsVirtualKeyCode": code, "modifiers": held});
        if down {
            // What the system would do with these keys, the browser has to be told.
            let command = match (name, held & (2 | 4) != 0, held & 8 != 0) {
                ("a", true, _) => Some("selectAll"),
                ("z", true, false) => Some("undo"),
                ("z", true, true) | ("y", true, _) => Some("redo"),
                _ => None,
            };
            if let Some(command) = command {
                key["commands"] = json!([command]);
            }
            if name == "Enter" {
                key["type"] = json!("keyDown");
                key["text"] = json!("\r");
            }
        }
        self.tell("Input.dispatchKeyEvent", key)
    }

    /// Opens a drop-down list if there is one at this place.
    fn opens_list(&mut self, x: f32, y: f32) -> Result<bool> {
        if lock(&self.state).message.is_some() {
            return Ok(true);
        }
        let list = self.evaluate(&format!("{LIST}({x}, {y})"))?;
        let Some(names) = list["names"].as_array() else {
            return Ok(false);
        };
        let number = |key: &str| list[key].as_f64().unwrap_or(0.0) as f32;
        let choices = Choices {
            x: number("x"),
            y: number("y"),
            names: names
                .iter()
                .map(|n| n.as_str().unwrap_or("").to_string())
                .collect(),
            chosen: list["chosen"].as_u64().unwrap_or(0) as usize,
        };
        self.change(|state| state.choices = Some(choices));
        Ok(true)
    }

    fn hear(&mut self, event: &Value) -> Result<()> {
        let about = &event["params"];
        let ours = event["sessionId"].as_str() == self.session.as_deref();
        match event["method"].as_str().unwrap_or("") {
            "Target.targetCreated" => {
                self.tabs()?;
                // A tab that the shown page opened comes to the front.
                let info = &about["targetInfo"];
                let from = info["openerId"].as_str().map(String::from);
                if info["type"] == "page" && from.is_some() && from == lock(&self.state).current {
                    self.show(info["targetId"].as_str().unwrap_or(""))?;
                }
                Ok(())
            }
            "Target.targetDestroyed" | "Target.targetInfoChanged" => self.tabs(),
            "Browser.downloadWillBegin" => {
                let name = about["suggestedFilename"].as_str().unwrap_or("a file");
                let note = format!(
                    "{name} was not downloaded. Open the page in your own browser to download it."
                );
                self.change(|state| state.note = Some(note));
                Ok(())
            }
            "Page.screencastFrame" if ours => {
                let done = json!({"sessionId": about["sessionId"]});
                self.tell("Page.screencastFrameAck", done)?;
                let data = about["data"].as_str().unwrap_or("");
                if data == self.last {
                    return Ok(());
                }
                self.last = data.to_string();
                if self.size.2 > 1.0 {
                    self.sharpen = Some(Instant::now() + STILL);
                }
                self.picture(data)
            }
            "Page.frameStartedLoading" if ours => {
                self.change(|state| state.loading = true);
                Ok(())
            }
            "Page.frameStoppedLoading" if ours => {
                self.change(|state| state.loading = false);
                self.history()
            }
            "Page.navigatedWithinDocument" if ours => self.history(),
            "Page.javascriptDialogOpening" if ours => {
                let word = |key: &str| about[key].as_str().unwrap_or("").to_string();
                let message = Message {
                    kind: word("type"),
                    text: word("message"),
                    answer: word("defaultPrompt"),
                };
                self.change(|state| state.message = Some(message));
                Ok(())
            }
            "Page.javascriptDialogClosed" if ours => {
                self.change(|state| state.message = None);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

const SELECTED: &str = "(() => { const e = document.activeElement;
  if (e && e.type === 'password') return '';
  if (e && typeof e.selectionStart === 'number') return e.value.slice(e.selectionStart, e.selectionEnd);
  return String(getSelection()); })()";

const LIST: &str = "((x, y) => { let e = document.elementFromPoint(x, y);
  e = e && e.closest('select'); if (!e || e.disabled || e.multiple || e.size > 1) return null;
  window.__maaxList = e; e.focus(); const r = e.getBoundingClientRect();
  return { x: r.left, y: r.bottom, chosen: Math.max(0, e.selectedIndex),
    names: [...e.options].slice(0, 500).map(o => o.text.trim()) }; })";

/// The Windows code of the key that types this letter.
fn code_of(letter: char) -> u32 {
    match letter.to_ascii_uppercase() {
        l @ ('A'..='Z' | '0'..='9' | ' ') => l as u32,
        _ => 0,
    }
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for letter in text.bytes().filter(|b| *b != b'=') {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    Some(bytes)
}
