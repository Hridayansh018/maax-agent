//! What the interface knows and how it reacts. It never touches the terminal or
//! the agent's process itself: `outbox`, `restart` and `exit` say what to do.

use super::input::Editor;
use crate::config::Config;
use crate::connectors::{self, Connector, Model};
use crate::documents::{self, Doc};
use crate::store::{Choices, Profile, Session};
use crate::tools::visible;
use crate::{media, process};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// A model that takes longer than this may be overloaded.
const SLOW: Duration = Duration::from_secs(20);

pub const COMMANDS: [(&str, &str, &str); 28] = [
    ("help", "", "Show the commands and keys"),
    (
        "connect",
        "[SERVICE]",
        "Connect an AI service: only its key is needed",
    ),
    (
        "model",
        "[NAME]",
        "Switch between the models you have set up",
    ),
    (
        "models",
        "[SEARCH]",
        "Browse all models of your services, free and paid",
    ),
    (
        "disconnect",
        "[SERVICE]",
        "Delete a service's key and its models",
    ),
    (
        "context",
        "[SIZE]",
        "Show tokens and how full the context is",
    ),
    ("compact", "", "Summarize the chat to free up context"),
    ("clear", "", "Start a new chat"),
    ("resume", "", "Continue an earlier chat"),
    ("agent", "", "Switch to one of your agents"),
    ("mcp", "[add|remove]", "Tools from MCP servers"),
    ("browser", "[on|off]", "Let the agent use a browser"),
    (
        "playwright",
        "[on|off]",
        "Let Playwright drive that browser. Needs Node.js",
    ),
    (
        "computer",
        "[on|off]",
        "Let the agent use your screen, mouse and keyboard",
    ),
    ("telegram", "", "Use MaaX from your phone"),
    ("status", "", "Check which models are live"),
    (
        "doc",
        "[ACTION]",
        "Create, read, change and convert documents",
    ),
    ("file", "FILE", "Attach a document or another file"),
    ("image", "FILE", "Attach an image"),
    ("paste", "", "Attach the image you copied"),
    ("copy", "", "Copy the last answer"),
    ("export", "", "Save this chat as a Markdown file"),
    ("cd", "FOLDER", "Work in another folder"),
    ("tools", "", "Show what the agent can do"),
    ("reload", "", "Read your settings again"),
    ("version", "", "Show the MaaX version"),
    ("quit", "", "Close MaaX"),
    ("exit", "", "Close MaaX"),
];

const KEYS: [(&str, &str); 9] = [
    (
        "Enter",
        "Send. Shift+Enter, Alt+Enter or Ctrl+J starts a new line",
    ),
    ("Esc", "Stop the agent, or close a list"),
    ("Up, Down", "Earlier messages"),
    ("Tab", "Complete a command or file name"),
    ("@name", "Mention a file. Images are attached"),
    ("!command", "Run a command yourself. The AI does not see it"),
    ("Page Up, wheel", "Scroll"),
    ("Shift+drag", "Select text with the mouse"),
    ("Ctrl+C twice", "Close MaaX"),
];

pub enum Entry {
    Banner,
    User(String),
    Answer(String),
    /// An answer that is still being written.
    Partial(String),
    Tool(String, String),
    Note(String),
    Error(String),
    /// What the agent wants to do.
    Request(String, String),
    Decision(bool, String),
    Table(String, Vec<(String, String)>),
    Output(String),
}

pub struct Item {
    pub entry: Entry,
    /// The lines drawn for a certain width.
    pub drawn: Option<(u16, Vec<Line<'static>>)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Starting,
    Ready,
    Working(Instant),
    Stopped,
}

pub struct Approval {
    pub id: u64,
    pub always: String,
    pub choice: usize,
    shown: Instant,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Model,
    Session,
    Agent,
    /// Which service to connect or disconnect.
    Connect,
    Disconnect,
    /// Every model of the connected services. Values are "service\nmodel".
    Browse,
}

/// The key of a service, while it is being typed.
pub struct Secret {
    pub service: &'static Connector,
    pub key: String,
}

/// Results of work done beside the agent.
enum Job {
    Show(Entry),
    Connected(&'static Connector, Result<(String, Vec<Model>), String>),
    /// A model was set up under this name.
    Added(Result<String, String>),
    Disconnected(&'static str, Result<(), String>),
    Models(
        Vec<(&'static Connector, Result<Vec<Model>, String>)>,
        String,
    ),
}

pub struct Choice {
    pub label: String,
    pub detail: String,
    value: Option<String>,
}

pub struct Picker {
    kind: Kind,
    pub title: &'static str,
    items: Vec<Choice>,
    pub filter: String,
    pub selected: usize,
}

impl Picker {
    /// What fits the search. Matches in the name come before the rest.
    pub fn shown(&self) -> Vec<&Choice> {
        let filter = self.filter.trim().to_lowercase();
        let rank = |c: &Choice| {
            let label = c.label.to_lowercase();
            let all = format!("{label} {}", c.detail.to_lowercase());
            if label.starts_with(&filter) {
                Some(0)
            } else if label.contains(&filter) {
                Some(1)
            } else {
                // Every word must be somewhere, as in "free images".
                let found = filter.split_whitespace().all(|word| all.contains(word));
                found.then_some(2)
            }
        };
        let mut shown: Vec<_> = self.items.iter().filter(|c| rank(c).is_some()).collect();
        shown.sort_by_key(|c| rank(c));
        shown
    }
}

/// Something offered while typing.
pub struct Suggestion {
    pub label: String,
    pub detail: String,
    /// The typed text is replaced from here.
    start: usize,
    insert: String,
    /// Can run as it is.
    run: bool,
}

/// How to start the agent's process.
#[derive(Clone, Default)]
pub struct Target {
    pub session: Option<String>,
    pub agent: Option<String>,
    pub folder: Option<PathBuf>,
    pub plain: bool,
}

#[derive(Clone, Default)]
struct Backend {
    name: String,
    model: String,
    usable: bool,
    why_not: &'static str,
    context: Option<u64>,
}

#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub context: u64,
    pub input: u64,
    pub output: u64,
    pub estimated: bool,
}

pub enum Incoming {
    Message(Value),
    Note(String),
    Ended,
}

pub struct App {
    pub items: Vec<Item>,
    pub input: Editor,
    pub state: State,
    pub approval: Option<Approval>,
    pub picker: Option<Picker>,
    pub secret: Option<Secret>,
    /// The settings file, when it is not the usual one.
    pub config: Option<PathBuf>,
    /// A model to switch to once the agent knows it.
    next_model: Option<String>,
    /// What is being waited for beside the agent.
    pub waiting: Option<&'static str>,
    pub suggestion: usize,
    /// Suggestions stay closed until the text changes.
    dismissed: Option<String>,
    pub scroll: usize,
    pub attached: Vec<PathBuf>,
    /// Since when a model is being asked.
    asking: Option<Instant>,
    /// The agent was asked to stop.
    stopping: bool,
    pub folder: PathBuf,
    pub agent: Option<String>,
    pub usage: Usage,
    pub outbox: Vec<Value>,
    pub restart: Option<Target>,
    pub exit: bool,
    pub redraw: bool,
    target: Target,
    session: Option<String>,
    /// The session has something to continue.
    saved: bool,
    /// Keep what is on screen when the agent's process starts again.
    keep: bool,
    backends: Vec<Backend>,
    backend: Option<String>,
    /// The backend that answered last.
    answered: Option<String>,
    tools: Vec<String>,
    choices: Choices,
    announce_model: bool,
    flash: Option<(String, Instant)>,
    quit_armed: Option<Instant>,
    files: Option<Vec<String>>,
    jobs: (Sender<Job>, Receiver<Job>),
    clipboard: Option<arboard::Clipboard>,
    pasted: Vec<PathBuf>,
}

impl App {
    pub fn new(target: Target) -> Self {
        Self {
            items: Vec::new(),
            input: Editor::default(),
            state: State::Starting,
            approval: None,
            picker: None,
            secret: None,
            config: None,
            next_model: None,
            waiting: None,
            suggestion: 0,
            dismissed: None,
            scroll: 0,
            attached: Vec::new(),
            asking: None,
            stopping: false,
            folder: PathBuf::new(),
            agent: None,
            usage: Usage::default(),
            outbox: Vec::new(),
            restart: None,
            exit: false,
            redraw: false,
            target,
            session: None,
            saved: false,
            keep: false,
            backends: Vec::new(),
            backend: None,
            answered: None,
            tools: Vec::new(),
            choices: Choices::load(),
            announce_model: false,
            flash: None,
            quit_armed: None,
            files: None,
            jobs: channel(),
            clipboard: None,
            pasted: Vec::new(),
        }
    }

    pub fn push(&mut self, entry: Entry) {
        self.items.push(Item { entry, drawn: None });
    }

    fn note(&mut self, text: impl Into<String>) {
        self.push(Entry::Note(text.into()));
    }

    fn error(&mut self, text: impl Into<String>) {
        self.push(Entry::Error(text.into()));
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now()));
    }

    /// A short hint for the bottom line, while it is fresh.
    pub fn hint(&self) -> Option<&str> {
        let (text, since) = self.flash.as_ref()?;
        (since.elapsed() < Duration::from_secs(4)).then_some(text)
    }

    /// How long the model has kept us waiting, if that is unusually long.
    pub fn slow(&self) -> Option<Duration> {
        let waited = self.asking?.elapsed();
        (self.working().is_some() && waited > SLOW).then_some(waited)
    }

    pub fn working(&self) -> Option<Duration> {
        match self.state {
            State::Working(since) if self.approval.is_none() => Some(since.elapsed()),
            _ => None,
        }
    }

    fn busy(&self) -> bool {
        matches!(self.state, State::Working(_) | State::Starting)
    }

    /// Whether the window changes by itself.
    pub fn animated(&self) -> bool {
        self.working().is_some() || self.waiting.is_some() || self.hint().is_some()
    }

    fn work(&mut self) {
        self.state = State::Working(Instant::now());
        self.stopping = false;
    }

    // --- Models and tokens ---

    fn current(&self) -> Option<&Backend> {
        let named = |name: &String| self.backends.iter().find(|b| b.name == *name);
        self.backend
            .as_ref()
            .or(self.answered.as_ref())
            .and_then(named)
            .or(self.backends.iter().find(|b| b.usable))
    }

    pub fn model(&self) -> String {
        match (self.current(), &self.backend) {
            (None, _) if self.state == State::Starting => "starting".into(),
            (None, _) => "no model ready".into(),
            (Some(b), Some(_)) => format!("{} ({})", b.model, b.name),
            (Some(b), None) => format!("{} ({}, automatic)", b.model, b.name),
        }
    }

    pub fn limit(&self) -> Option<u64> {
        let backend = self.current()?;
        self.choices
            .contexts
            .get(&backend.name)
            .copied()
            .or(backend.context)
    }

    fn show_context(&mut self) {
        let u = self.usage;
        let about = if u.estimated { "about " } else { "" };
        let used = match self.limit() {
            Some(limit) => format!(
                "{about}{} of {} tokens ({}%)",
                count(u.context),
                count(limit),
                percent(u.context, limit)
            ),
            None => format!("{about}{} tokens", count(u.context)),
        };
        let mut rows = vec![
            ("Model".to_string(), self.model()),
            ("Context".into(), used),
            (
                "Read in this chat".into(),
                format!("{about}{} tokens", count(u.input)),
            ),
            (
                "Written in this chat".into(),
                format!("{about}{} tokens", count(u.output)),
            ),
        ];
        if self.limit().is_none() {
            let tip = "Tell MaaX how much the model can hold: /context 32k";
            rows.push(("Limit".into(), tip.into()));
        }
        if let Some(session) = &self.session {
            rows.push(("Session".into(), session.clone()));
        }
        self.push(Entry::Table("Tokens and context".into(), rows));
    }

    fn set_limit(&mut self, text: &str) {
        let Some(name) = self.current().map(|b| b.name.clone()) else {
            return self.error("No model is ready yet.");
        };
        match size(text) {
            Some(limit) => {
                self.choices.contexts.insert(name, limit);
                self.save_choices();
                self.show_context();
            }
            None => self.error("Give a size in tokens, for example /context 32768 or /context 32k"),
        }
    }

    #[cfg(test)]
    pub fn browse_for_test(&mut self, service: &str, models: Vec<Model>) {
        self.browse(vec![(connectors::find(service).unwrap(), Ok(models))], "");
    }

    #[cfg(test)]
    pub fn expect_for_test(&mut self, name: &str) {
        self.next_model = Some(name.into());
    }

    fn save_choices(&mut self) {
        if cfg!(test) {
            return;
        }
        if let Err(error) = self.choices.save() {
            self.error(format!("Cannot remember this choice: {error:#}"));
        }
    }

    fn pick_model(&mut self) {
        let order = self.backends.iter().filter(|b| b.usable);
        let order: Vec<&str> = order.map(|b| b.name.as_str()).collect();
        let mut items = vec![Choice {
            label: "Automatic".into(),
            detail: if order.is_empty() {
                "nothing is ready".into()
            } else {
                format!("tries {}", order.join(", then "))
            },
            value: None,
        }];
        items.extend(self.backends.iter().map(|b| Choice {
            label: b.name.clone(),
            detail: match b.why_not {
                "" => b.model.clone(),
                why => format!("{} ({why})", b.model),
            },
            value: Some(b.name.clone()),
        }));
        let same = |c: &Choice| c.value == self.backend;
        let selected = items.iter().position(same).unwrap_or(0);
        self.open_picker(Kind::Model, "Switch model", items, selected);
    }

    fn use_model(&mut self, name: Option<String>) {
        if let Some(name) = &name {
            let Some(backend) = self
                .backends
                .iter()
                .find(|b| b.name.eq_ignore_ascii_case(name))
            else {
                return self.error(format!(
                    "You have no model named '{name}'. Type /model for the list."
                ));
            };
            if !backend.usable {
                let text = format!(
                    "{name}: {}. Type /connect, or change it in the MaaX app under Settings.",
                    backend.why_not
                );
                return self.error(text);
            }
            self.backend = Some(backend.name.clone());
        } else {
            self.backend = None;
        }
        self.choices.backend = self.backend.clone();
        self.save_choices();
        self.announce_model = true;
        self.send_model();
    }

    /// Tests must not depend on the choice saved on this PC.
    #[cfg(test)]
    pub fn backend_for_test(&mut self, backend: Option<String>) {
        self.backend = backend;
        self.choices = Choices::default();
    }

    fn send_model(&mut self) {
        self.outbox
            .push(json!({"type": "model", "backend": self.backend}));
    }

    // --- Messages from the agent ---

    /// Takes in results of `!` commands.
    pub fn collect_jobs(&mut self) -> bool {
        let done: Vec<Job> = self.jobs.1.try_iter().collect();
        let any = !done.is_empty();
        for job in done {
            if !matches!(job, Job::Show(_)) {
                self.waiting = None;
            }
            match job {
                Job::Show(entry) => self.push(entry),
                Job::Connected(service, Ok((name, models))) => {
                    let free = models
                        .iter()
                        .filter(|m| m.price.starts_with("free"))
                        .count();
                    self.note(format!(
                        "{} is connected: {} models, {free} of them free. Choose one below.",
                        service.name,
                        models.len()
                    ));
                    self.next_model = Some(name);
                    self.outbox.push(json!({"type": "settings"}));
                    self.browse(vec![(service, Ok(models))], "");
                }
                Job::Added(Ok(name)) => {
                    self.next_model = Some(name);
                    self.outbox.push(json!({"type": "settings"}));
                }
                Job::Disconnected(name, Ok(())) => {
                    self.note(format!("{name} was disconnected and its key deleted."));
                    self.outbox.push(json!({"type": "settings"}));
                }
                Job::Connected(_, Err(e)) | Job::Added(Err(e)) | Job::Disconnected(_, Err(e)) => {
                    self.error(e);
                }
                Job::Models(lists, search) => self.browse(lists, &search),
            }
        }
        any
    }

    // --- Extra tools ---

    fn mcp(&mut self, rest: &str) {
        let parts = crate::mcp::split(rest);
        let words: Vec<&str> = parts.iter().map(String::as_str).collect();
        let file = self.config.clone();
        let result = match words.as_slice() {
            [] => {
                self.outbox.push(json!({"type": "mcp"}));
                return self.work();
            }
            ["add", name, ..] if parts.len() > 2 => {
                crate::config::add_server(file.as_deref(), name, &parts[2..])
            }
            ["remove", name] => crate::config::remove_server(file.as_deref(), name),
            _ => {
                let tip = "Use /mcp, /mcp add NAME COMMAND or https://..., or /mcp remove NAME";
                return self.error(tip);
            }
        };
        match result {
            Ok(()) => self.note("Saved. The agent uses it from your next message."),
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn switch(&mut self, name: &str, title: &str, rest: &str) {
        let Some(config) = self.settings() else {
            return;
        };
        let now = match name {
            "browser_use" => config.browser_use,
            "playwright" => config.playwright,
            _ => config.computer_use,
        };
        let on = match rest {
            "on" => true,
            "off" => false,
            "" => !now,
            _ => return self.error(format!("Use {} with on or off", title.to_lowercase())),
        };
        match crate::config::switch(self.config.as_deref(), name, on) {
            Ok(()) if on => self.note(format!(
                "{title} is on. The agent still asks before it acts."
            )),
            Ok(()) => self.note(format!("{title} is off.")),
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    // --- Services ---

    fn work_beside(&mut self, what: &'static str, work: impl FnOnce() -> Job + Send + 'static) {
        self.waiting = Some(what);
        let sender = self.jobs.0.clone();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
    }

    fn settings(&mut self) -> Option<Config> {
        match Config::load(self.config.as_deref()) {
            Ok(config) => Some(config),
            Err(error) => {
                self.error(format!("{error:#}"));
                None
            }
        }
    }

    fn pick_service(&mut self, kind: Kind) {
        let Some(config) = self.settings() else {
            return;
        };
        let connect = kind == Kind::Connect;
        let services = connectors::ALL.iter().filter_map(|c| {
            let connected = c.key(&config).is_some();
            (connect || connected).then(|| Choice {
                label: c.name.into(),
                detail: match connected {
                    true if connect => format!("connected, choose to change the key. {}", c.about),
                    _ => c.about.into(),
                },
                value: Some(c.id.into()),
            })
        });
        let services: Vec<_> = services.collect();
        if services.is_empty() {
            return self.flash("No service is connected yet. Type /connect");
        }
        let title = match connect {
            true => "Connect a service",
            false => "Disconnect: deletes the key and its models",
        };
        self.open_picker(kind, title, services, 0);
    }

    fn ask_key(&mut self, service: &'static Connector) {
        self.note(format!(
            "Get a {} key here: {}",
            service.name, service.key_page
        ));
        self.scroll = 0;
        self.secret = Some(Secret {
            service,
            key: String::new(),
        });
    }

    fn connect(&mut self, name: &str) {
        match connectors::find(name) {
            Ok(service) => self.ask_key(service),
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn save_key(&mut self) {
        let Some(secret) = self.secret.take() else {
            return;
        };
        let file = self.config.clone();
        self.work_beside("Checking the key", move || {
            let result = connectors::connect(file.as_deref(), secret.service.id, &secret.key);
            Job::Connected(secret.service, result.map_err(|e| format!("{e:#}")))
        });
    }

    fn disconnect(&mut self, name: &str) {
        let service = match connectors::find(name) {
            Ok(service) => service,
            Err(error) => return self.error(format!("{error:#}")),
        };
        let file = self.config.clone();
        self.work_beside("Disconnecting", move || {
            let result = connectors::disconnect(file.as_deref(), service.id);
            Job::Disconnected(service.name, result.map_err(|e| format!("{e:#}")))
        });
    }

    /// Gets the models of every connected service.
    fn load_models(&mut self, search: &str) {
        let Some(config) = self.settings() else {
            return;
        };
        let connected: Vec<_> = connectors::ALL
            .iter()
            .filter_map(|c| Some((c, c.key(&config)?.1)))
            .collect();
        if connected.is_empty() {
            return self.flash("Connect a service first: type /connect");
        }
        let search = search.to_string();
        self.work_beside("Loading models", move || {
            let jobs: Vec<_> = connected
                .into_iter()
                .map(|(c, key)| {
                    let ask = move || c.models(&key).map_err(|e| format!("{e:#}"));
                    (c, std::thread::spawn(ask))
                })
                .collect();
            let lists = jobs.into_iter().map(|(c, job)| {
                (
                    c,
                    job.join().unwrap_or_else(|_| Err("cannot be read".into())),
                )
            });
            Job::Models(lists.collect(), search)
        });
    }

    fn browse(
        &mut self,
        lists: Vec<(&'static Connector, Result<Vec<Model>, String>)>,
        search: &str,
    ) {
        let mut items = Vec::new();
        for (service, models) in lists {
            match models {
                Ok(models) => items.extend(models.into_iter().map(|m| Choice {
                    detail: format!("{}, {}", service.name, m.facts()),
                    value: Some(format!("{}\n{}", service.id, m.id)),
                    label: visible(&m.id),
                })),
                Err(error) => self.error(format!("{}: {error}", service.name)),
            }
        }
        if !items.is_empty() {
            // Free models of every service come first.
            items.sort_by_key(|c: &Choice| !c.detail.contains(", free"));
            self.open_picker(
                Kind::Browse,
                "Choose a model, search for example: free images",
                items,
                0,
            );
            if let Some(picker) = &mut self.picker {
                picker.filter = search.to_string();
            }
        }
    }

    fn add_model(&mut self, choice: &str) {
        let Some((service, model)) = choice.split_once('\n') else {
            return;
        };
        let (service, model) = (service.to_string(), model.to_string());
        let file = self.config.clone();
        self.work_beside("Setting up the model", move || {
            let result = connectors::use_model(file.as_deref(), &service, &model);
            Job::Added(result.map_err(|e| format!("{e:#}")))
        });
    }

    pub fn receive(&mut self, incoming: Incoming) {
        let message = match incoming {
            Incoming::Message(message) => message,
            Incoming::Note(text) => return self.note(visible(&text)),
            Incoming::Ended => {
                self.approval = None;
                if self.state != State::Stopped {
                    self.state = State::Stopped;
                    self.error("The agent stopped. Type /reload to start it again.");
                }
                return;
            }
        };
        let text = |key: &str| message[key].as_str().unwrap_or("").to_string();
        self.asking = None;
        let kind = message["type"].as_str().unwrap_or("");
        // The whole text replaces its parts.
        if ["text", "answer", "again", "error"].contains(&kind) {
            self.partial(None);
        }
        match message["type"].as_str().unwrap_or("") {
            "ready" => self.ready(&message),
            "settings" => {
                self.read_backends(&message);
                if let Some(name) = self.next_model.take() {
                    self.use_model(Some(name));
                } else if let Some(name) = self.backend.clone()
                    && !self.backends.iter().any(|b| b.name == name)
                {
                    self.use_model(None);
                }
            }
            "model" => {
                self.backend = message["backend"].as_str().map(String::from);
                self.answered = None;
                if std::mem::take(&mut self.announce_model) {
                    self.note(format!("Now using {}", self.model()));
                }
            }
            "asking" | "again" => self.asking = Some(Instant::now()),
            "delta" => self.partial(Some(&text("text"))),
            "stopped" => {
                if let Some(Item {
                    entry: Entry::Partial(said),
                    ..
                }) = self.items.last_mut()
                {
                    let said = std::mem::take(said);
                    self.partial(None);
                    self.push(Entry::Answer(said));
                }
                self.state = State::Ready;
                self.approval = None;
                self.stopping = false;
                self.saved = true;
                self.note("Stopped. You can go on, or choose another model with /model.");
            }
            "text" => self.push(Entry::Answer(text("text"))),
            "tool" => self.push(Entry::Tool(text("name"), text("about"))),
            "usage" => {
                self.answered = message["backend"].as_str().map(String::from);
                self.read_usage(&message["usage"]);
            }
            "approval" => {
                self.push(Entry::Request(text("action"), text("detail")));
                self.scroll = 0;
                self.approval = Some(Approval {
                    id: message["id"].as_u64().unwrap_or(0),
                    always: text("always"),
                    choice: 0,
                    shown: Instant::now(),
                });
            }
            "answer" => {
                self.state = State::Ready;
                self.saved = true;
                self.push(Entry::Answer(text("text")));
                self.warn_if_full();
            }
            "compacted" => {
                self.state = State::Ready;
                self.read_usage(&message["usage"]);
                self.note(format!(
                    "The chat was summarized. It now uses about {} tokens.",
                    count(self.usage.context)
                ));
            }
            "mcp" => {
                self.state = State::Ready;
                let rows = message["items"].as_array().into_iter().flatten();
                let cell = |v: &Value| visible(v.as_str().unwrap_or(""));
                let rows: Vec<_> = rows.map(|r| (cell(&r[0]), cell(&r[1]))).collect();
                if rows.is_empty() {
                    self.note(
                        "No MCP servers yet. Add one with: /mcp add NAME COMMAND, or /mcp add NAME https://...",
                    );
                } else {
                    self.push(Entry::Table("MCP servers".into(), rows));
                }
            }
            "status" => {
                self.state = State::Ready;
                let rows = message["items"].as_array().into_iter().flatten();
                let cell = |v: &Value| visible(v.as_str().unwrap_or(""));
                let rows = rows.map(|r| (cell(&r[0]), cell(&r[1]))).collect();
                self.push(Entry::Table("Your models".into(), rows));
            }
            "error" => {
                self.state = State::Ready;
                self.approval = None;
                self.error(text("text"));
            }
            _ => {}
        }
    }

    fn read_usage(&mut self, usage: &Value) {
        let number = |key: &str| usage[key].as_u64().unwrap_or(0);
        self.usage = Usage {
            context: number("context"),
            input: number("input"),
            output: number("output"),
            estimated: usage["estimated"] == true,
        };
    }

    fn read_backends(&mut self, message: &Value) {
        let list = message["backends"].as_array().into_iter().flatten();
        self.backends = list
            .map(|b| {
                let word = |key: &str| b[key].as_str().unwrap_or("").to_string();
                let why_not = match (b["paused"] == true, b["key"] == true) {
                    (true, _) => "paused",
                    (_, false) => "no key",
                    _ => "",
                };
                Backend {
                    name: word("name"),
                    model: word("model"),
                    usable: why_not.is_empty(),
                    why_not,
                    context: b["context"].as_u64(),
                }
            })
            .collect();
    }

    fn warn_if_full(&mut self) {
        if let Some(limit) = self.limit() {
            let used = percent(self.usage.context, limit);
            if used >= 80 {
                self.note(format!("The context is {used}% full. /compact makes room."));
            }
        }
    }

    fn ready(&mut self, message: &Value) {
        let text = |key: &str| message[key].as_str().map(String::from);
        self.state = State::Ready;
        self.session = text("session");
        self.agent = text("agent");
        self.folder = text("folder").unwrap_or_default().into();
        self.files = None;
        let list = message["tools"].as_array().into_iter().flatten();
        self.tools = list.filter_map(|t| t.as_str().map(String::from)).collect();
        self.read_backends(message);

        let earlier = message["history"].as_array().cloned().unwrap_or_default();
        self.saved = !earlier.is_empty();
        if std::mem::take(&mut self.keep) {
            // The same chat goes on, with the model that was in use.
            if self.backend.is_some() {
                self.send_model();
            }
            return;
        }
        self.items.clear();
        self.scroll = 0;
        self.usage = Usage::default();
        self.answered = None;
        self.push(Entry::Banner);
        self.backend = message["backend"].as_str().map(String::from);
        if self.backend.is_none()
            && let Some(name) = self.choices.backend.clone()
            && self.backends.iter().any(|b| b.name == name && b.usable)
        {
            self.backend = Some(name);
            self.send_model();
        }
        if !self.backends.iter().any(|b| b.usable) {
            self.error("No model is ready yet. Type /connect to add an AI service with its key");
        }
        if whole_disk(&self.folder) && !self.tools.is_empty() {
            self.error(format!(
                "The agent can read everything in {} without asking. Pick a project with /cd",
                self.folder.display()
            ));
        }
        for old in earlier {
            let said = old["text"].as_str().unwrap_or("").to_string();
            self.push(match old["role"].as_str() {
                Some("user") => Entry::User(said),
                _ => Entry::Answer(said),
            });
        }
    }

    // --- Sending ---

    fn send(&mut self) {
        let text = self.input.text().trim().to_string();
        if text.is_empty() && self.attached.is_empty() {
            return;
        }
        if let Some(command) = text.strip_prefix('/') {
            let (name, rest) = command
                .split_once(char::is_whitespace)
                .unwrap_or((command, ""));
            if self.command(name, rest.trim()) {
                self.input.take();
            }
            return;
        }
        if let Some(line) = text.strip_prefix('!') {
            if !line.trim().is_empty() {
                self.input.take();
                self.run_shell(line.trim().to_string());
            }
            return;
        }
        if self.state != State::Ready {
            return self.flash(match self.state {
                State::Stopped => "The agent has stopped. Type /reload",
                _ => "Wait for the answer, or press Esc to stop it",
            });
        }
        self.input.take();
        for path in mentioned(&text) {
            let path = self.folder.join(path);
            if is_image(&path) && path.is_file() && !self.attached.contains(&path) {
                self.attached.push(path);
            }
        }
        let files = std::mem::take(&mut self.attached);
        let text = match text.is_empty() {
            true if files.iter().all(|f| is_image(f)) => "What is in this image?".into(),
            true => "What is in this file?".into(),
            false => text,
        };
        let mut shown = text.clone();
        for file in &files {
            let kind = if is_image(file) { "image" } else { "file" };
            shown += &format!("\n[{kind}: {}]", file_name(file));
        }
        let files: Vec<_> = files.iter().map(|f| f.to_string_lossy()).collect();
        self.outbox
            .push(json!({"type": "message", "text": text, "files": files}));
        self.push(Entry::User(shown));
        self.scroll = 0;
        self.work();
    }

    fn run_shell(&mut self, line: String) {
        self.push(Entry::User(format!("!{line}")));
        let (sender, folder) = (self.jobs.0.clone(), self.folder.clone());
        std::thread::spawn(move || {
            let mut command = process::shell(&line);
            command.current_dir(folder);
            let entry = match process::run(command, &[], Duration::from_secs(300)) {
                Ok(out) if out.success() && out.text.trim().is_empty() => {
                    Entry::Note("Done".into())
                }
                Ok(out) if out.success() => Entry::Output(visible(out.text.trim_end())),
                Ok(out) => Entry::Error(visible(&format!(
                    "{}\n{}",
                    out.text.trim_end(),
                    out.describe()
                ))),
                Err(error) => Entry::Error(format!("{error:#}")),
            };
            let _ = sender.send(Job::Show(entry));
        });
    }

    /// Returns false to leave the text in place, so that it can be corrected.
    fn command(&mut self, name: &str, rest: &str) -> bool {
        let known = COMMANDS.iter().any(|(n, _, _)| *n == name);
        if !known {
            self.flash(format!(
                "There is no command /{name}. Type / to see them all"
            ));
            return false;
        }
        let anytime = [
            "help",
            "connect",
            "disconnect",
            "models",
            "context",
            "copy",
            "export",
            "tools",
            "version",
            "quit",
            "exit",
            "file",
            "image",
            "paste",
            "doc",
            "telegram",
        ];
        if self.busy() && !anytime.contains(&name) {
            self.flash("Wait for the answer, or press Esc to stop it");
            return false;
        }
        match name {
            "help" => {
                let commands = COMMANDS.iter().filter(|c| c.0 != "quit");
                let rows = commands.map(|(n, a, d)| (format!("/{n} {a}"), d.to_string()));
                self.push(Entry::Table("Commands".into(), rows.collect()));
                let rows = KEYS.iter().map(|(k, d)| (k.to_string(), d.to_string()));
                self.push(Entry::Table("Keys".into(), rows.collect()));
            }
            "connect" if rest.is_empty() => self.pick_service(Kind::Connect),
            "connect" => self.connect(rest),
            "disconnect" if rest.is_empty() => self.pick_service(Kind::Disconnect),
            "disconnect" => self.disconnect(rest),
            "models" => self.load_models(rest),
            "model" if rest.is_empty() => self.pick_model(),
            "model" if ["auto", "automatic"].contains(&rest) => self.use_model(None),
            "model" => self.use_model(Some(rest.to_string())),
            "context" if rest.is_empty() => self.show_context(),
            "context" => self.set_limit(rest),
            "compact" => {
                self.outbox.push(json!({"type": "compact"}));
                self.work();
            }
            "clear" => {
                self.attached.clear();
                self.outbox.push(json!({"type": "clear"}));
                self.state = State::Starting;
            }
            "resume" => self.pick_session(),
            "agent" => self.pick_agent(),
            "mcp" => self.mcp(rest),
            "browser" => self.switch("browser_use", "Browser use", rest),
            "playwright" => self.switch("playwright", "Playwright", rest),
            "computer" => self.switch("computer_use", "Computer use", rest),
            "status" => {
                self.outbox.push(json!({"type": "status"}));
                self.work();
            }
            "image" if rest.is_empty() => {
                self.flash("Add a file name, for example /image photo.jpg");
                return false;
            }
            "telegram" => self.note(
                "MaaX can answer you in Telegram while it runs on this PC:\n\
                 1. In Telegram, ask @BotFather for a new bot. It gives you a token.\n\
                 2. In a terminal, run: maax telegram connect\n\
                 3. Then run: maax telegram\n\
                 It shows a code, so that the bot answers only you.",
            ),
            "doc" => self.document(rest),
            "file" if rest.is_empty() => {
                self.flash("Add a file name, for example /file report.pdf");
                return false;
            }
            "file" => self.attach_file(rest.trim_matches('"')),
            "image" => self.attach(rest.trim_matches('"')),
            "paste" => self.paste_image(),
            "copy" => self.copy_answer(),
            "export" => self.export(),
            "cd" => return self.change_folder(rest.trim_matches('"')),
            "tools" => {
                let rows: Vec<_> = self
                    .tools
                    .iter()
                    .map(|t| (t.clone(), String::new()))
                    .collect();
                if rows.is_empty() {
                    self.note("This chat has no tools: it only talks.");
                } else {
                    self.push(Entry::Table("The agent can use".into(), rows));
                }
            }
            "reload" => self.start_again("Settings were read again."),
            "version" => self.note(format!("MaaX {}", env!("CARGO_PKG_VERSION"))),
            _ => self.exit = true,
        }
        self.scroll = 0;
        true
    }

    /// Starts the agent's process again and goes on with the same chat.
    fn start_again(&mut self, why: &str) {
        self.keep = true;
        self.approval = None;
        self.state = State::Starting;
        self.restart = Some(if self.saved {
            Target {
                session: self.session.clone(),
                ..Target::default()
            }
        } else {
            Target {
                session: None,
                folder: Some(self.folder.clone()),
                agent: self.agent.clone(),
                ..self.target.clone()
            }
        });
        self.note(why);
    }

    /// Adds to the answer that is being written, or takes it away.
    fn partial(&mut self, more: Option<&str>) {
        let last = self.items.last_mut();
        match (last.map(|i| (&mut i.entry, &mut i.drawn)), more) {
            (Some((Entry::Partial(text), drawn)), Some(more)) => {
                text.push_str(more);
                *drawn = None;
            }
            (Some((Entry::Partial(_), _)), None) => drop(self.items.pop()),
            (_, Some(more)) => self.push(Entry::Partial(more.into())),
            (_, None) => {}
        }
    }

    /// Asks the agent to give up on its answer. The second time, ends it.
    fn interrupt(&mut self) {
        if !std::mem::replace(&mut self.stopping, true) {
            self.approval = None;
            self.outbox.push(json!({"type": "stop"}));
            return self.flash("Stopping. Press Esc again to stop at once");
        }
        self.stopping = false;
        self.start_again("Stopped. The AI will not remember your last message.");
        self.outbox.clear();
    }

    fn change_folder(&mut self, folder: &str) -> bool {
        let path = std::path::absolute(self.folder.join(folder)).unwrap_or_default();
        if folder.is_empty() || !path.is_dir() {
            self.flash("Give a folder that exists, for example /cd D:\\videos");
            return false;
        }
        self.state = State::Starting;
        self.target = Target {
            folder: Some(path),
            plain: self.target.plain,
            ..Target::default()
        };
        self.restart = Some(self.target.clone());
        true
    }

    /// The same as `maax doc`, in the folder of this chat.
    fn document(&mut self, rest: &str) {
        #[derive(clap::Parser)]
        #[command(name = "/doc", disable_help_subcommand = true)]
        struct Line {
            #[command(subcommand)]
            action: Doc,
        }
        let mut words = vec!["/doc".to_string()];
        words.extend(documents::split(rest));
        if words.len() == 1 {
            words.push("list".into());
        }
        let action = match <Line as clap::Parser>::try_parse_from(words) {
            Ok(line) => line.action,
            Err(error) => {
                let text = error.to_string();
                return match error.use_stderr() {
                    true => self.error(text.trim().trim_start_matches("error: ")),
                    false => self.push(Entry::Output(text.trim().into())),
                };
            }
        };
        self.files = None;
        let folder = self.folder.clone();
        self.push(Entry::User(format!("/doc {rest}").trim_end().into()));
        self.work_beside("Working on documents", move || {
            Job::Show(match documents::run(&action, &folder) {
                Ok(text) => Entry::Output(visible(&text)),
                Err(error) => Entry::Error(format!("{error:#}")),
            })
        });
    }

    fn attach_file(&mut self, name: &str) {
        let path = self.folder.join(name);
        if is_image(&path) {
            return self.attach(name);
        }
        if !path.is_file() {
            return self.error(format!("There is no file {}", path.display()));
        }
        let name = file_name(&path);
        self.flash(format!("Attached {name}. Now type your question"));
        self.attached.push(path);
    }

    fn attach(&mut self, name: &str) {
        let path = self.folder.join(name);
        match media::Picture::open(&path) {
            Ok(picture) => {
                self.flash(format!("Attached {}. Now type your question", picture.name));
                self.attached.push(path);
            }
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, arboard::Error> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new()?);
        }
        self.clipboard
            .as_mut()
            .ok_or(arboard::Error::ClipboardNotSupported)
    }

    fn paste_image(&mut self) {
        let image = match self.clipboard().and_then(|c| c.get_image()) {
            Ok(image) => image,
            Err(_) => return self.flash("There is no copied image"),
        };
        let name = format!(
            "maax-pasted-{}-{}.png",
            std::process::id(),
            self.pasted.len() + 1
        );
        let path = std::env::temp_dir().join(name);
        let (width, height) = (image.width as u32, image.height as u32);
        let saved = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
            .is_some_and(|image| image.save(&path).is_ok());
        if saved {
            self.pasted.push(path.clone());
            self.attached.push(path);
            self.flash("Attached the copied image. Now type your question");
        } else {
            self.error("The copied image cannot be read.");
        }
    }

    fn copy_answer(&mut self) {
        let last = self.items.iter().rev().find_map(|i| match &i.entry {
            Entry::Answer(text) => Some(text.clone()),
            _ => None,
        });
        let Some(text) = last else {
            return self.flash("There is no answer to copy yet");
        };
        match self.clipboard().and_then(|c| c.set_text(text)) {
            Ok(()) => self.flash("Copied the last answer"),
            Err(error) => self.error(format!("Cannot copy: {error}")),
        }
    }

    fn export(&mut self) {
        let mut text = String::from("# MaaX chat\n");
        for item in &self.items {
            match &item.entry {
                Entry::User(said) => text += &format!("\n## You\n\n{said}\n"),
                Entry::Answer(said) => text += &format!("\n## MaaX\n\n{said}\n"),
                _ => {}
            }
        }
        let id = self.session.as_deref().unwrap_or("chat");
        let name = format!("maax-chat-{id}.md");
        match std::fs::write(self.folder.join(&name), text) {
            Ok(()) => self.note(format!("Saved {name} in {}", self.folder.display())),
            Err(error) => self.error(format!("Cannot save the chat: {error}")),
        }
    }

    // --- Lists ---

    fn open_picker(
        &mut self,
        kind: Kind,
        title: &'static str,
        items: Vec<Choice>,
        selected: usize,
    ) {
        self.picker = Some(Picker {
            kind,
            title,
            items,
            filter: String::new(),
            selected,
        });
    }

    fn pick_session(&mut self) {
        let sessions = Session::list();
        if sessions.is_empty() {
            return self.flash("There are no saved chats yet");
        }
        let items = sessions.into_iter().map(|s| Choice {
            label: visible(&s.title),
            detail: format!("{}  {}", ago(s.updated), file_name(&s.folder)),
            value: Some(s.id),
        });
        self.open_picker(Kind::Session, "Continue a chat", items.collect(), 0);
    }

    fn pick_agent(&mut self) {
        let mut items = vec![Choice {
            label: "MaaX".into(),
            detail: "no special instructions".into(),
            value: None,
        }];
        items.extend(Profile::names().into_iter().map(|name| Choice {
            detail: Profile::load(&name).map_or("cannot be read".into(), |p| {
                visible(p.instructions.lines().next().unwrap_or(""))
            }),
            label: name.clone(),
            value: Some(name),
        }));
        self.open_picker(Kind::Agent, "Switch agent", items, 0);
    }

    fn pick(&mut self) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        let Some(value) = picker.shown().get(picker.selected).map(|c| c.value.clone()) else {
            self.picker = Some(picker);
            return;
        };
        match picker.kind {
            Kind::Model => self.use_model(value),
            Kind::Connect => self.connect(&value.unwrap_or_default()),
            Kind::Disconnect => self.disconnect(&value.unwrap_or_default()),
            Kind::Browse => self.add_model(&value.unwrap_or_default()),
            Kind::Session | Kind::Agent => {
                let folder = Some(self.folder.clone());
                self.target = match picker.kind {
                    Kind::Session => Target {
                        session: value,
                        ..Target::default()
                    },
                    _ if value.is_some() => Target {
                        agent: value,
                        ..Target::default()
                    },
                    _ => Target {
                        folder,
                        ..Target::default()
                    },
                };
                self.state = State::Starting;
                self.restart = Some(self.target.clone());
            }
        }
    }

    pub fn suggestions(&mut self) -> Vec<Suggestion> {
        let text = self.input.text();
        if self.picker.is_some()
            || self.secret.is_some()
            || self.approval.is_some()
            || self.dismissed.as_deref() == Some(text)
        {
            return Vec::new();
        }
        if let Some(typed) = text.strip_prefix('/') {
            if typed.contains(char::is_whitespace) || self.input.cursor() < text.len() {
                return Vec::new();
            }
            // What was typed exactly comes first, then what begins with it.
            let rank = |name: &str| match name {
                _ if name == typed => Some(0),
                _ if name.starts_with(typed) => Some(1),
                _ if typed.len() > 1 && name.contains(typed) => Some(2),
                _ => None,
            };
            let mut hits: Vec<_> = COMMANDS
                .iter()
                .filter(|c| rank(c.0).is_some() && (c.0 != "quit" || typed.starts_with('q')))
                .collect();
            hits.sort_by_key(|c| rank(c.0));
            return hits
                .into_iter()
                .map(|(name, args, about)| Suggestion {
                    label: format!("/{name} {args}").trim_end().to_string(),
                    detail: about.to_string(),
                    start: 0,
                    insert: format!("/{name}{}", if args.is_empty() { "" } else { " " }),
                    run: args.is_empty() || args.starts_with('['),
                })
                .collect();
        }
        let Some((start, typed)) = self.input.mention() else {
            return Vec::new();
        };
        let typed = typed.to_lowercase();
        if self.files.is_none() {
            self.files = Some(list_files(&self.folder));
        }
        let files = self.files.iter().flatten();
        files
            .filter(|f| f.to_lowercase().contains(&typed))
            .take(50)
            .map(|file| Suggestion {
                label: file.clone(),
                detail: String::new(),
                start,
                insert: if file.contains(' ') {
                    format!("@\"{file}\" ")
                } else {
                    format!("@{file} ")
                },
                run: false,
            })
            .collect()
    }

    // --- Keys ---

    /// Text that arrived at once. It never sends itself or answers a question.
    pub fn paste(&mut self, text: &str) {
        if self.approval.is_some() {
            return;
        }
        if let Some(secret) = &mut self.secret {
            secret.key += text.trim();
            return;
        }
        match &mut self.picker {
            Some(picker) => picker.filter += text.trim(),
            None => self.input.insert(text),
        }
        self.suggestion = 0;
    }

    pub fn scroll_by(&mut self, lines: isize) {
        self.scroll = self.scroll.saturating_add_signed(lines);
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // AltGr arrives as Ctrl+Alt and types ordinary characters.
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let command = ctrl && !alt;
        match key.code {
            KeyCode::Char('c') if command => return self.ctrl_c(),
            KeyCode::Char('d') if command && self.input.is_empty() => return self.exit = true,
            KeyCode::Char('l') if command => return self.redraw = true,
            KeyCode::PageUp => return self.scroll_by(10),
            KeyCode::PageDown => return self.scroll_by(-10),
            _ => {}
        }
        if self.approval.is_some() {
            return self.approval_key(key.code);
        }
        if let Some(secret) = &mut self.secret {
            match key.code {
                KeyCode::Esc => self.secret = None,
                KeyCode::Enter if !secret.key.is_empty() => self.save_key(),
                KeyCode::Backspace => drop(secret.key.pop()),
                KeyCode::Char('u') if command => secret.key.clear(),
                KeyCode::Char(c) if !command => secret.key.push(c),
                _ => {}
            }
            return;
        }
        if self.picker.is_some() {
            return self.picker_key(key.code, command);
        }
        let suggestions = self.suggestions();
        let chosen = suggestions.get(self.suggestion.min(suggestions.len().saturating_sub(1)));
        let newline = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
        match key.code {
            KeyCode::Up if chosen.is_some() => {
                let last = suggestions.len() - 1;
                self.suggestion = self.suggestion.min(last).checked_sub(1).unwrap_or(last);
                return;
            }
            KeyCode::Down if chosen.is_some() => {
                self.suggestion = (self.suggestion + 1) % suggestions.len();
                return;
            }
            KeyCode::Tab | KeyCode::Enter if chosen.is_some() && !newline => {
                if let Some(chosen) = chosen {
                    let run = chosen.run && key.code == KeyCode::Enter;
                    self.input.replace_from(chosen.start, &chosen.insert);
                    if run {
                        self.send();
                    }
                }
            }
            KeyCode::Esc if chosen.is_some() => self.dismissed = Some(self.input.text().into()),
            KeyCode::Esc if matches!(self.state, State::Working(_)) => self.interrupt(),
            KeyCode::Esc => self.input.clear(),
            KeyCode::Enter if newline => self.input.insert("\n"),
            KeyCode::Char('j') if command => self.input.insert("\n"),
            KeyCode::Enter => self.send(),
            KeyCode::Char('a') if command => self.input.home(),
            KeyCode::Char('e') if command => self.input.end(),
            KeyCode::Char('u') if command => self.input.clear(),
            KeyCode::Char('w') if command => self.input.delete_word(),
            KeyCode::Char(c) if !command => self.input.insert(&c.to_string()),
            KeyCode::Backspace if command => self.input.delete_word(),
            KeyCode::Backspace if self.input.is_empty() => drop(self.attached.pop()),
            KeyCode::Backspace => self.input.backspace(),
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up => self.input.up(),
            KeyCode::Down => self.input.down(),
            _ => return,
        }
        self.suggestion = 0;
    }

    fn ctrl_c(&mut self) {
        if self.secret.take().is_some() || self.picker.take().is_some() {
            return;
        }
        if matches!(self.state, State::Working(_)) {
            return self.interrupt();
        }
        if !self.input.is_empty() {
            return self.input.clear();
        }
        let soon = |t: Instant| t.elapsed() < Duration::from_secs(3);
        if self.quit_armed.is_some_and(soon) {
            self.exit = true;
        } else {
            self.quit_armed = Some(Instant::now());
            self.flash("Press Ctrl+C again to close MaaX");
        }
    }

    fn approval_key(&mut self, code: KeyCode) {
        let Some(approval) = &mut self.approval else {
            return;
        };
        // Keys meant for the message box must not allow anything.
        if approval.shown.elapsed() < Duration::from_millis(600) {
            return;
        }
        match code {
            KeyCode::Up => approval.choice = (approval.choice + 2) % 3,
            KeyCode::Down | KeyCode::Tab => approval.choice = (approval.choice + 1) % 3,
            KeyCode::Char('y') | KeyCode::Char('1') => self.decide(0),
            KeyCode::Char('n') | KeyCode::Char('2') | KeyCode::Esc => self.decide(1),
            KeyCode::Char('a') | KeyCode::Char('3') => self.decide(2),
            KeyCode::Enter => {
                let choice = approval.choice;
                self.decide(choice);
            }
            _ => {}
        }
    }

    fn decide(&mut self, choice: usize) {
        let Some(approval) = self.approval.take() else {
            return;
        };
        let (decision, said) = match choice {
            0 => ("yes", "Allowed".to_string()),
            2 => ("always", format!("Always allowed: {}", approval.always)),
            _ => ("no", "Not allowed".to_string()),
        };
        self.outbox
            .push(json!({"type": "approval", "id": approval.id, "decision": decision}));
        self.push(Entry::Decision(decision != "no", said));
        self.work();
    }

    fn picker_key(&mut self, code: KeyCode, command: bool) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let count = picker.shown().len();
        match code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Enter => self.pick(),
            KeyCode::Up if count > 0 => picker.selected = (picker.selected + count - 1) % count,
            KeyCode::Down if count > 0 => picker.selected = (picker.selected + 1) % count,
            KeyCode::Backspace => {
                picker.filter.pop();
                picker.selected = 0;
            }
            KeyCode::Char(c) if !command => {
                picker.filter.push(c);
                picker.selected = 0;
            }
            _ => {}
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        for file in &self.pasted {
            let _ = std::fs::remove_file(file);
        }
    }
}

pub fn count(tokens: u64) -> String {
    match tokens {
        0..1000 => tokens.to_string(),
        1000..1_000_000 => format!("{:.1}k", tokens as f64 / 1000.0),
        _ => format!("{:.1}M", tokens as f64 / 1_000_000.0),
    }
}

pub fn percent(used: u64, limit: u64) -> u64 {
    used * 100 / limit.max(1)
}

/// Reads "32768", "32k" or "1m".
fn size(text: &str) -> Option<u64> {
    let text = text.trim().to_lowercase().replace([',', '_'], "");
    let (number, unit) = match text.strip_suffix('k') {
        Some(number) => (number, 1024),
        None => match text.strip_suffix('m') {
            Some(number) => (number, 1024 * 1024),
            None => (text.as_str(), 1),
        },
    };
    let size = number.parse::<u64>().ok()?.checked_mul(unit)?;
    (size >= 1000).then_some(size)
}

pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    visible(&name.to_string_lossy())
}

fn is_image(path: &Path) -> bool {
    let end = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    ["png", "jpg", "jpeg", "webp", "gif", "bmp"].contains(&end.as_str())
}

/// The files written as @name or @"name with spaces".
fn mentioned(text: &str) -> Vec<&str> {
    let parts = text.split('@').skip(1);
    parts
        .filter_map(|part| match part.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next(),
            None => part.split_whitespace().next(),
        })
        .collect()
}

/// A folder that is far more than one project.
fn whole_disk(folder: &Path) -> bool {
    folder.parent().is_none() || std::env::home_dir().is_some_and(|home| home == folder)
}

fn list_files(root: &Path) -> Vec<String> {
    const MOST: usize = 3000;
    let mut found = Vec::new();
    let mut folders = std::collections::VecDeque::from([root.to_path_buf()]);
    let mut looked = 0;
    while let Some(folder) = folders.pop_front() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            looked += 1;
            if looked > MOST * 5 || found.len() >= MOST {
                return found;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push_back(entry.path()),
                Ok(kind) if kind.is_file() => {
                    let path = entry.path();
                    let short = path.strip_prefix(root).unwrap_or(&path);
                    found.push(short.to_string_lossy().replace('\\', "/"));
                }
                _ => {}
            }
        }
    }
    found
}

fn ago(time: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    match now.map_or(0, |n| n.as_secs()).saturating_sub(time) {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}
