//! What the app knows and does. `view` draws it.

use crate::attached::Attached;
use crate::bot::Bot;
use crate::browser::Browser;
use crate::data::{Agent, Api, Look, Model, Paths, Result, Server, Service, Session, TOOLS};
use crate::documents::{Documents, Wish};
use crate::link::{Running, Start, State};
use crate::theme;
use eframe::egui::{Context, TextureHandle, Ui, ViewportCommand};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

pub const MAX_FILES: usize = 8;

#[derive(PartialEq, Clone, Copy)]
pub enum Page {
    Chat,
    Browser,
    Documents,
    History,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Tab {
    Services,
    Models,
    Tools,
    Telegram,
    Look,
}

/// Something that is being fetched.
#[derive(Default)]
pub enum Fetch<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> From<Result<T>> for Fetch<T> {
    fn from(result: Result<T>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) => Self::Failed(error.to_string()),
        }
    }
}

pub enum Dialog {
    NewAgent(Agent),
    Api {
        api: Api,
        old: Option<String>,
        key: String,
        models: Fetch<Vec<String>>,
    },
    /// Enter a service's key.
    Key {
        service: Service,
        key: String,
    },
    /// Pick one of a service's models.
    Models {
        service: String,
        list: Fetch<Vec<Model>>,
        search: String,
        free: bool,
    },
    Server {
        name: String,
        what: String,
    },
    Delete(Target),
}

#[derive(Clone)]
pub enum Target {
    Api(String),
    Agent(String),
    Session(String, String),
    /// A service's id and name.
    Service(String, String),
    Server(String),
}

/// Results of work done beside the window.
pub enum Answer {
    Services(Result<Vec<Service>>),
    /// The service's id, and the model that was set up.
    Connected(String, Result<String>),
    /// A model that was added, to be used in the open chat.
    Added(Result<String>),
    Models(String, Result<Vec<Model>>),
    ApiModels(Result<Vec<String>>),
    Status(String),
    Changed(Result<()>),
}

pub struct Desktop {
    pub(crate) paths: Paths,
    pub(crate) page: Page,
    pub(crate) tab: Tab,
    pub(crate) running: Vec<Running>,
    pub(crate) selected: usize,
    pub(crate) agents: Vec<String>,
    pub(crate) sessions: Vec<Session>,
    pub(crate) apis: Vec<Api>,
    pub(crate) services: Fetch<Vec<Service>>,
    pub(crate) servers: Vec<Server>,
    pub(crate) browser_use: bool,
    pub(crate) computer_use: bool,
    pub(crate) look: Look,
    pub(crate) logo: Option<TextureHandle>,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) problem: Option<String>,
    /// What is being done right now.
    pub(crate) busy: Option<&'static str>,
    pub(crate) status: String,
    pub(crate) search: String,
    pub(crate) documents: Documents,
    pub(crate) browser: Browser,
    pub(crate) playwright: bool,
    pub(crate) bot: Bot,
    answers: (Sender<Answer>, Receiver<Answer>),
    dressed: bool,
}

impl Desktop {
    pub fn new(paths: Paths) -> Self {
        let look = paths.look();
        let documents = Documents::new(&paths, look.documents.clone());
        let mut app = Self {
            page: Page::Chat,
            tab: Tab::Services,
            running: Vec::new(),
            selected: 0,
            agents: Vec::new(),
            sessions: Vec::new(),
            apis: Vec::new(),
            services: Fetch::Idle,
            servers: Vec::new(),
            browser_use: false,
            computer_use: false,
            look,
            documents,
            browser: Browser::new(paths.home.join("browser")),
            playwright: false,
            bot: Bot::default(),
            logo: None,
            dialog: None,
            problem: None,
            busy: None,
            status: String::new(),
            search: String::new(),
            answers: channel(),
            dressed: false,
            paths,
        };
        app.reload();
        app
    }

    pub(crate) fn reload(&mut self) {
        self.agents = self.paths.agents();
        self.sessions = self.paths.sessions();
        self.servers = self.paths.servers();
        self.browser_use = self.paths.switched_on("browser_use");
        self.computer_use = self.paths.switched_on("computer_use");
        self.playwright = self.paths.switched_on("playwright");
        match self.paths.apis() {
            Ok(apis) => self.apis = apis,
            Err(error) => self.problem = Some(error.to_string()),
        }
    }

    /// The settings changed: show it here and in the open chats.
    fn changed(&mut self) {
        self.reload();
        self.running.iter_mut().for_each(Running::refresh);
    }

    /// Shows a failure, or refreshes everything after a success.
    pub(crate) fn finish(&mut self, result: Result<()>) -> bool {
        match result {
            Ok(()) => {
                self.problem = None;
                self.changed();
                true
            }
            Err(error) => {
                self.problem = Some(error.to_string());
                false
            }
        }
    }

    pub(crate) fn start(&mut self, start: Start, ctx: &Context) {
        match Running::start(&self.paths, start, ctx) {
            Ok(agent) => {
                self.running.push(agent);
                self.selected = self.running.len() - 1;
                self.page = Page::Chat;
                self.problem = None;
            }
            Err(error) => self.problem = Some(error.to_string()),
        }
    }

    /// Opens a saved chat, or shows it if it is open: two must not write to it.
    pub(crate) fn open_session(&mut self, session: &Session, ctx: &Context) {
        let live =
            |a: &Running| a.session.as_ref() == Some(&session.id) && a.state != State::Stopped;
        match self.running.iter().position(live) {
            Some(i) => {
                self.selected = i;
                self.page = Page::Chat;
            }
            None => {
                let name = title(session);
                // Chats from before 0.2 could only talk. Nobody chose that, so they
                // get the tools now. Those still ask first.
                let start = match session.plain {
                    true => Start::Upgrade(session.id.clone(), name),
                    false => Start::Session(session.id.clone(), name),
                };
                self.start(start, ctx);
            }
        }
    }

    pub(crate) fn close(&mut self, i: usize) {
        self.running.remove(i);
        if self.selected > i {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.running.len().saturating_sub(1));
        self.sessions = self.paths.sessions();
    }

    pub(crate) fn go(&mut self, page: Page, ctx: &Context) {
        self.page = page;
        self.problem = None;
        self.reload();
        if page == Page::Settings && !matches!(self.services, Fetch::Loading) {
            self.load_services(ctx);
        }
    }

    // --- Work beside the window ---

    pub(crate) fn beside(
        &mut self,
        what: Option<&'static str>,
        ctx: &Context,
        work: impl FnOnce(&Paths) -> Answer + Send + 'static,
    ) {
        if what.is_some() {
            self.busy = what;
        }
        let (sender, paths, ctx) = (self.answers.0.clone(), self.paths.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(work(&paths));
            ctx.request_repaint();
        });
    }

    pub(crate) fn load_services(&mut self, ctx: &Context) {
        if !matches!(self.services, Fetch::Ready(_)) {
            self.services = Fetch::Loading;
        }
        self.beside(None, ctx, |paths| Answer::Services(paths.services()));
    }

    pub(crate) fn browse(&mut self, service: &str, ctx: &Context) {
        self.problem = None;
        self.dialog = Some(Dialog::Models {
            service: service.into(),
            list: Fetch::Loading,
            search: String::new(),
            free: false,
        });
        let id = service.to_string();
        self.beside(None, ctx, move |paths| {
            let models = paths.service_models(&id);
            Answer::Models(id, models)
        });
    }

    fn collect(&mut self, ctx: &Context) {
        while let Ok(answer) = self.answers.1.try_recv() {
            match answer {
                Answer::Services(services) => self.services = services.into(),
                Answer::Models(id, models) => {
                    if let Some(Dialog::Models { service, list, .. }) = &mut self.dialog
                        && *service == id
                    {
                        *list = models.into();
                    }
                }
                Answer::ApiModels(found) => {
                    if let Some(Dialog::Api { models, .. }) = &mut self.dialog {
                        *models = found.into();
                    }
                }
                Answer::Status(status) => {
                    self.busy = None;
                    self.status = status;
                }
                Answer::Connected(id, Ok(_)) => {
                    self.busy = None;
                    self.changed();
                    self.load_services(ctx);
                    // Choosing a model is the next step.
                    self.browse(&id, ctx);
                }
                Answer::Added(Ok(name)) => {
                    self.busy = None;
                    self.changed();
                    if self.page == Page::Chat
                        && let Some(agent) = self.running.get_mut(self.selected)
                    {
                        agent.use_model(Some(name));
                    }
                }
                Answer::Changed(result) => {
                    self.busy = None;
                    self.finish(result);
                    self.load_services(ctx);
                }
                Answer::Connected(_, Err(error)) | Answer::Added(Err(error)) => {
                    self.busy = None;
                    self.problem = Some(error.to_string());
                }
            }
        }
    }

    // --- Dialogs ---

    pub(crate) fn new_agent(&mut self) {
        self.problem = None;
        self.dialog = Some(Dialog::NewAgent(Agent {
            tools: TOOLS.iter().map(|(id, _)| id.to_string()).collect(),
            ..Default::default()
        }));
    }

    /// Carries out a dialog. Returns false to keep it open with the problem shown.
    pub(crate) fn confirm(&mut self, dialog: &Dialog, ctx: &Context) -> bool {
        match dialog {
            Dialog::NewAgent(agent) => {
                let created = self.paths.create_agent(agent);
                if !self.finish(created) {
                    return false;
                }
                self.start(Start::Agent(agent.name.trim().to_string()), ctx);
                true
            }
            Dialog::Api { api, old, key, .. } => {
                let mut api = api.clone();
                if !key.trim().is_empty() && api.key_name.trim().is_empty() {
                    api.key_name = key_name(&api.name);
                }
                let saved = self.paths.save_api(&api, old.as_deref()).and_then(|()| {
                    if !key.trim().is_empty() {
                        let input = format!("{}\n", key.trim());
                        self.paths
                            .maax(&["key", "set", api.key_name.trim()], &input)?;
                    }
                    Ok(())
                });
                self.finish(saved)
            }
            Dialog::Key { service, key } => {
                if key.trim().is_empty() {
                    self.problem = Some("Paste the key first.".into());
                    return false;
                }
                let (id, key) = (service.id.clone(), key.clone());
                self.beside(Some("Checking the key..."), ctx, move |paths| {
                    let result = paths.connect(&id, &key);
                    Answer::Connected(id, result)
                });
                true
            }
            Dialog::Models { .. } => true,
            Dialog::Server { name, what } => {
                let added = self.paths.add_server(name, what);
                self.finish(added)
            }
            Dialog::Delete(target) => {
                let deleted = match target {
                    Target::Api(name) => self.paths.delete_api(name),
                    Target::Agent(name) => self.paths.delete_agent(name),
                    Target::Session(id, _) => self.paths.delete_session(id),
                    Target::Server(name) => self.paths.remove_server(name),
                    Target::Service(id, _) => {
                        let id = id.clone();
                        self.beside(Some("Disconnecting..."), ctx, move |paths| {
                            Answer::Changed(paths.disconnect(&id))
                        });
                        return true;
                    }
                };
                self.finish(deleted)
            }
        }
    }

    /// What the Documents page wants from the rest of the app.
    pub(crate) fn grant(&mut self, ctx: &Context) {
        for wish in std::mem::take(&mut self.documents.wishes) {
            match wish {
                Wish::Folder(folder) => {
                    self.look.documents = Some(folder);
                    let _ = self.paths.save_look(&self.look);
                }
                Wish::Ask(path) => {
                    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                        continue;
                    };
                    self.start(Start::Chat(folder.to_path_buf()), ctx);
                    self.type_message(&format!("About {}: ", name.to_string_lossy()));
                }
            }
        }
    }

    /// Opens a document on the Documents page.
    pub fn open_document(&mut self, path: &Path, ctx: &Context) {
        self.page = Page::Documents;
        self.documents.open(path, ctx);
    }

    // --- For the start of the program, and tests ---

    /// Starts a chat in a folder.
    pub fn open_folder(&mut self, folder: &Path, ctx: &Context) {
        match std::path::absolute(folder) {
            Ok(folder) if folder.is_dir() => self.start(Start::Chat(folder), ctx),
            _ => self.problem = Some(format!("There is no folder {}", folder.display())),
        }
    }

    /// Opens an address on the Browser page.
    pub fn open_site(&mut self, url: &str, ctx: &Context) {
        self.page = Page::Browser;
        self.browser.open(url, ctx);
    }

    /// Attaches a file to the open chat's next message.
    pub fn attach(&mut self, path: &Path, ctx: &Context) {
        if let Some(agent) = self.running.get_mut(self.selected) {
            match Attached::open(path, ctx) {
                Ok(file) => agent.attached.push(file),
                Err(error) => self.problem = Some(error.to_string()),
            }
        }
    }

    /// Puts text in the message box of the open chat.
    pub fn type_message(&mut self, text: &str) {
        if let Some(agent) = self.running.get_mut(self.selected) {
            agent.draft.push_str(text);
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        theme::apply(ui.ctx(), &self.look.theme, self.look.size);
        if !self.dressed {
            // The fonts are there from the next frame on.
            theme::fonts(ui.ctx(), self.look.font.as_deref());
            self.dressed = true;
            self.logo = crate::view::logo(ui.ctx());
            if self.look.telegram {
                let ctx = ui.ctx().clone();
                self.bot.start(&self.paths, &self.documents.folder, &ctx);
            }
            ui.ctx().request_repaint();
            return;
        }
        self.bot.update();
        let mut answered = false;
        for agent in &mut self.running {
            answered |= agent.update();
        }
        if answered {
            self.sessions = self.paths.sessions();
        }
        if self.running.iter().any(|a| a.wants_browser) {
            self.browser.start(ui.ctx());
            if let Some(result) = self.browser.ready() {
                let waiting = self.running.iter_mut().filter(|a| a.wants_browser);
                waiting.for_each(|a| a.browser_runs(result.clone().err()));
            }
        }
        if self.page != Page::Browser {
            self.browser.rest();
        }
        self.collect(&ui.ctx().clone());
        self.draw(ui);
        self.grant(&ui.ctx().clone());
        if ui.input(|i| i.viewport().close_requested()) && self.documents.holds() {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
            self.page = Page::Documents;
        }
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// What a chat is called in lists.
pub(crate) fn title(session: &Session) -> String {
    let text = session.title.lines().next().unwrap_or("").trim();
    match (&session.agent, text.is_empty()) {
        (Some(agent), _) => agent.clone(),
        (None, true) => "Chat".into(),
        (None, false) if text.chars().count() > 28 => {
            text.chars().take(27).collect::<String>() + "…"
        }
        _ => text.into(),
    }
}

fn key_name(api: &str) -> String {
    let safe = |c: char| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        }
    };
    format!(
        "{}_API_KEY",
        api.trim().chars().map(safe).collect::<String>()
    )
}
