//! One running agent: a `maax serve` process that exchanges JSON lines.

use crate::attached::Attached;
use crate::data::{Paths, Result};
use eframe::egui::Context;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

pub enum Entry {
    User(String, Vec<Attached>),
    Agent(String),
    Note(String),
    Error(String),
    Approval(Approval),
}

pub struct Approval {
    pub id: u64,
    pub action: String,
    pub detail: String,
    /// What "always" would cover.
    pub always: String,
    pub answer: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Starting,
    Ready,
    Working,
    NeedsYou,
    Stopped,
}

enum Line {
    Message(Value),
    Note(String),
    Ended,
}

pub struct Running {
    pub name: String,
    pub folder: PathBuf,
    pub session: Option<String>,
    pub entries: Vec<Entry>,
    pub state: State,
    pub draft: String,
    /// The APIs it can use: name and model.
    pub models: Vec<(String, String)>,
    /// The API to use, or all active ones in order.
    pub model: Option<String>,
    /// The API that answered last.
    pub answered: Option<String>,
    /// Tokens in the conversation, and how many fit if that is known.
    pub tokens: u64,
    pub limit: Option<u64>,
    limits: Vec<(String, u64)>,
    /// Since when it works, and since when a model is being asked.
    pub since: Instant,
    pub asking: Option<Instant>,
    /// The answer that is being written.
    pub partial: String,
    /// Since when it was asked to stop.
    pub stopping: Option<Instant>,
    /// It waits for the app to start the browser.
    pub wants_browser: bool,
    /// The browser tab it works in.
    pub tab: Option<String>,
    /// To be sent with the next message.
    pub attached: Vec<Attached>,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Line>,
}

pub enum Start {
    Agent(String),
    Chat(PathBuf),
    /// A chat without a project. It has all tools, and a folder of its own.
    Open,
    /// A saved session: its id and the name to show.
    Session(String, String),
    /// The same for a chat that could only talk: from now on it has tools.
    Upgrade(String, String),
}

impl Running {
    pub fn start(paths: &Paths, start: Start, ctx: &Context) -> Result<Self> {
        let mut command = paths.command();
        command.arg("serve").env("MAAX_APP_BROWSER", "1");
        let (name, folder) = match start {
            Start::Agent(name) => {
                command.args(["--agent", &name]);
                (name, PathBuf::new())
            }
            Start::Chat(folder) => {
                command.current_dir(&folder);
                ("Chat".to_string(), folder)
            }
            Start::Open => {
                let folder = paths.workspace()?;
                command.current_dir(&folder);
                ("AI chat".to_string(), folder)
            }
            Start::Upgrade(id, name) => {
                let folder = paths.workspace()?;
                command.args(["--session", &id, "--folder"]).arg(&folder);
                (name, folder)
            }
            Start::Session(id, name) => {
                command.args(["--session", &id]);
                (name, PathBuf::new())
            }
        };
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start the MaaX CLI ({e}). Is it installed?"))?;
        let (sender, lines) = channel();
        let notes = sender.clone();
        if let Some(out) = child.stdout.take() {
            read(
                out,
                sender,
                ctx.clone(),
                true,
                |line| match serde_json::from_str(&line) {
                    Ok(message) => Line::Message(message),
                    Err(_) => Line::Note(line),
                },
            );
        }
        if let Some(err) = child.stderr.take() {
            read(err, notes, ctx.clone(), false, Line::Note);
        }
        Ok(Self {
            name,
            folder,
            session: None,
            entries: Vec::new(),
            state: State::Starting,
            draft: String::new(),
            attached: Vec::new(),
            models: Vec::new(),
            model: None,
            answered: None,
            tokens: 0,
            limit: None,
            limits: Vec::new(),
            since: Instant::now(),
            asking: None,
            partial: String::new(),
            stopping: None,
            wants_browser: false,
            tab: None,
            stdin: child.stdin.take(),
            child,
            lines,
        })
    }

    /// Takes in what arrived. Returns true when an answer was finished.
    pub fn update(&mut self) -> bool {
        let mut answered = false;
        while let Ok(line) = self.lines.try_recv() {
            let message = match line {
                Line::Message(message) => message,
                Line::Note(text) => {
                    self.entries.push(Entry::Note(text));
                    continue;
                }
                Line::Ended => {
                    self.state = State::Stopped;
                    self.expire_approvals();
                    continue;
                }
            };
            let text = |key: &str| message[key].as_str().unwrap_or("").to_string();
            self.asking = None;
            match message["type"].as_str().unwrap_or("") {
                "ready" => {
                    self.state = State::Ready;
                    self.session = Some(text("session"));
                    self.folder = text("folder").into();
                    self.model = message["backend"].as_str().map(String::from);
                    self.read_models(&message);
                    for old in message["history"].as_array().into_iter().flatten() {
                        let text = old["text"].as_str().unwrap_or("").to_string();
                        self.entries.push(match old["role"].as_str() {
                            Some("user") => Entry::User(text, Vec::new()),
                            _ => Entry::Agent(text),
                        });
                    }
                }
                "settings" => self.read_models(&message),
                "asking" => self.asking = Some(Instant::now()),
                "delta" => self.partial += &text("text"),
                "again" => {
                    self.partial.clear();
                    self.asking = Some(Instant::now());
                }
                "stopped" => {
                    self.state = State::Ready;
                    self.stopping = None;
                    self.discard_sent();
                    let said = std::mem::take(&mut self.partial);
                    if !said.trim().is_empty() {
                        self.entries.push(Entry::Agent(said));
                    }
                    let note = "Stopped. You can go on, or choose another model below.";
                    self.entries.push(Entry::Note(note.into()));
                    // It was saved, so it belongs in the list of chats.
                    answered = true;
                }
                "browser" => self.wants_browser = true,
                "tab" => self.tab = message["id"].as_str().map(String::from),
                "model" => self.model = message["backend"].as_str().map(String::from),
                "usage" => {
                    self.tokens = message["usage"]["context"].as_u64().unwrap_or(0);
                    let name = text("backend");
                    let limit = self.limits.iter().find(|l| l.0 == name);
                    self.limit = limit.map(|l| l.1);
                    self.answered = Some(name);
                }
                "text" => {
                    self.partial.clear();
                    self.entries.push(Entry::Agent(text("text")));
                }
                "tool" => {
                    let line = format!("{} {} ({})", text("name"), text("about"), text("backend"));
                    self.entries.push(Entry::Note(line));
                }
                "approval" => {
                    self.state = State::NeedsYou;
                    self.entries.push(Entry::Approval(Approval {
                        id: message["id"].as_u64().unwrap_or(0),
                        action: text("action"),
                        detail: text("detail"),
                        always: text("always"),
                        answer: None,
                    }));
                }
                "answer" => {
                    self.state = State::Ready;
                    self.partial.clear();
                    self.stopping = None;
                    self.discard_sent();
                    self.entries.push(Entry::Agent(text("text")));
                    answered = true;
                }
                "error" => {
                    self.state = State::Ready;
                    self.partial.clear();
                    self.stopping = None;
                    self.discard_sent();
                    self.entries.push(Entry::Error(text("text")));
                }
                _ => {}
            }
        }
        answered
    }

    fn read_models(&mut self, message: &Value) {
        self.limits.clear();
        self.models.clear();
        for api in message["backends"].as_array().into_iter().flatten() {
            let word = |key: &str| api[key].as_str().unwrap_or("").to_string();
            if api["key"] == true && api["paused"] == false {
                self.models.push((word("name"), word("model")));
            }
            if let Some(limit) = api["context"].as_u64() {
                self.limits.push((word("name"), limit));
            }
        }
    }

    fn write(&mut self, message: Value) {
        let sent = match &mut self.stdin {
            Some(stdin) => writeln!(stdin, "{message}").and_then(|()| stdin.flush()),
            None => return,
        };
        if let Err(error) = sent {
            self.entries
                .push(Entry::Error(format!("The agent is not reachable: {error}")));
        }
    }

    pub fn send_draft(&mut self) {
        let mut text = self.draft.trim().to_string();
        if self.state != State::Ready || (text.is_empty() && self.attached.is_empty()) {
            return;
        }
        if text.is_empty() {
            let pictures = self.attached.iter().all(|f| f.preview.is_some());
            text = match pictures {
                true => "What is in this image?".into(),
                false => "What is in this file?".into(),
            };
        }
        self.draft.clear();
        self.state = State::Working;
        self.since = Instant::now();
        let pictures = std::mem::take(&mut self.attached);
        let files: Vec<_> = pictures.iter().map(|p| p.path.to_string_lossy()).collect();
        self.write(json!({"type": "message", "text": text, "files": files}));
        self.entries.push(Entry::User(text, pictures));
    }

    /// Asks which models there are, after the settings changed.
    pub fn refresh(&mut self) {
        if self.state != State::Stopped {
            self.write(json!({"type": "settings"}));
        }
    }

    /// Tells the agent that the browser runs, or why not.
    pub fn browser_runs(&mut self, problem: Option<String>) {
        self.wants_browser = false;
        self.write(json!({"type": "browser", "problem": problem}));
    }

    pub fn use_model(&mut self, name: Option<String>) {
        self.write(json!({"type": "model", "backend": name}));
        self.model = name;
    }

    pub fn decide(&mut self, id: u64, decision: &'static str) {
        for entry in &mut self.entries {
            if let Entry::Approval(a) = entry
                && a.id == id
                && a.answer.is_none()
            {
                a.answer = Some(match decision {
                    "yes" => "Allowed",
                    "always" => "Always allowed",
                    _ => "Not allowed",
                });
                self.state = State::Working;
                self.write(json!({"type": "approval", "id": id, "decision": decision}));
                return;
            }
        }
    }

    fn discard_sent(&self) {
        for entry in &self.entries {
            if let Entry::User(_, pictures) = entry {
                pictures.iter().for_each(Attached::discard);
            }
        }
    }

    fn expire_approvals(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Approval(a) = entry {
                a.answer.get_or_insert("Stopped before an answer");
            }
        }
    }

    /// Asks it to give up on the answer. The chat goes on.
    pub fn interrupt(&mut self) {
        self.stopping = Some(Instant::now());
        self.expire_approvals();
        self.state = State::Working;
        self.write(json!({"type": "stop"}));
    }

    /// Ends the agent and any command it is running.
    pub fn stop(&mut self) {
        if self.stdin.is_none() {
            return;
        }
        end(&mut self.child);
        self.stdin = None;
        self.state = State::Stopped;
        self.expire_approvals();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
        self.discard_sent();
        self.attached.iter().for_each(Attached::discard);
    }
}

fn read(
    source: impl Read + Send + 'static,
    sender: Sender<Line>,
    ctx: Context,
    main: bool,
    parse: impl Fn(String) -> Line + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut source = BufReader::new(source);
        let mut bytes = Vec::new();
        while source.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
            bytes.clear();
            if !line.is_empty() && sender.send(parse(line)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        if main {
            let _ = sender.send(Line::Ended);
            ctx.request_repaint();
        }
    });
}

/// Ends a program and everything it started.
pub fn end(child: &mut Child) {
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
    hide_window(&mut killer);
    if matches!(child.try_wait(), Ok(None)) {
        let _ = killer.stdout(Stdio::null()).stderr(Stdio::null()).status();
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Stops Windows from flashing a console window for each program.
pub fn hide_window(_command: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(_command, CREATE_NO_WINDOW);
    }
}
