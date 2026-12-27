//! What the agent can do, and what it must ask about first.

use crate::agent::{Agent, Event};
use crate::backend::Manager;
#[cfg(feature = "computer")]
use crate::computer::Computer;
use crate::config::{self, Config};
use crate::documents;
use crate::mcp::Mcp;
use crate::media::{self, Picture};
use crate::pipeline::Pipeline;
use crate::playwright;
use crate::process;
use crate::store::Profile;
use crate::web;
use anyhow::{Context, Result, bail};
use maax_browser::Tab;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const MAX_OUTPUT: usize = 20_000;
/// Starts the key of an approval to read a whole folder.
const READ_IN: &str = "read-in:";

/// The answer to a request for approval.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Yes,
    No,
    Always,
}

/// Asks the user about an action: what, its details, and what "always" covers.
pub type Ask = Box<dyn FnMut(&str, &str, &str) -> Decision>;

pub type BrowserHost = Box<dyn FnMut() -> Result<()>>;

fn definitions() -> Value {
    fn tool(name: &str, about: &str, properties: Value, required: &[&str]) -> Value {
        json!({"type": "function", "function": {"name": name, "description": about,
            "parameters": {"type": "object", "properties": properties, "required": required}}})
    }
    let text = |about: &str| json!({"type": "string", "description": about});
    let mut all = json!([
        tool(
            "read_file",
            "Read a text file. Long files are cut; use offset to continue.",
            json!({"path": text("File path"),
                "offset": {"type": "integer", "description": "First line to read, from 1"}}),
            &["path"]
        ),
        tool(
            "list_dir",
            "List the files and folders in a folder.",
            json!({"path": text("Folder path, '.' for the current one")}),
            &["path"]
        ),
        tool(
            "view_image",
            "Look at a picture: a file, or an https:// address of an image.",
            json!({"path": text("Image file or https:// address")}),
            &["path"]
        ),
        tool(
            "view_video",
            "Look at evenly spaced frames of a video file, for example to check a finished video.",
            json!({"path": text("Video file"),
                "frames": {"type": "integer", "description": "How many, 1 to 8. Default 6"}}),
            &["path"]
        ),
        tool(
            "write_file",
            "Create a file or replace its whole contents.",
            json!({"path": text("File path"), "content": text("Full new contents")}),
            &["path", "content"]
        ),
        tool(
            "edit_file",
            "Replace one exact piece of text that occurs once in a file.",
            json!({"path": text("File path"), "old": text("Exact text to replace"),
                "new": text("Replacement text")}),
            &["path", "old", "new"]
        ),
        tool(
            "send_file",
            "Send a file to the user's phone.",
            json!({"path": text("The file")}),
            &["path"]
        ),
        tool(
            "run_command",
            "Run a shell command (PowerShell on Windows, sh elsewhere) in the current folder.",
            json!({"command": text("The command"),
                "timeout_secs": {"type": "integer", "description": "Default 600"}}),
            &["command"]
        ),
        tool(
            "run_agent",
            "Give a helper a task of its own. It starts without knowing this conversation, so \
             explain everything it needs. You get its final answer.",
            json!({"task": text("The whole task, with file names and what to report"),
                "agent": text("Name of one of the user's agents. Leave out for a general helper")}),
            &["task"]
        ),
        tool(
            "web_read",
            "Read a web page or a PDF on the web as clean text, without a browser. Use this for \
             research and reading. Long pages come in parts.",
            json!({"url": text("Full address"),
                "start": {"type": "integer", "description": "Read on from this character"},
                "links": {"type": "boolean", "description": "List the links on the page instead"}}),
            &["url"]
        ),
        tool(
            "web_crawl",
            "Read several pages of one website, following its links, for example all of its \
             documentation. Gives the beginning of each. Read whole pages with web_read.",
            json!({"url": text("Where to start"),
                "pages": {"type": "integer", "description": "How many, 1 to 30. Default 10"},
                "under": text("Only pages whose path starts with this, for example /docs/")}),
            &["url"]
        ),
        tool(
            "browser_open",
            "Open a web page in the browser and read it. For pages to click or fill in, or that \
             web_read cannot read.",
            json!({"url": text("Full address")}),
            &["url"]
        ),
        tool(
            "browser_read",
            "Read the open page again, or read on in a long one.",
            json!({"start": {"type": "integer", "description": "Read on from this character"}}),
            &[]
        ),
        tool(
            "browser_click",
            "Click something on the page by its number.",
            json!({"number": {"type": "integer"}, "why": text("What this does, for the user")}),
            &["number", "why"]
        ),
        tool(
            "browser_type",
            "Fill in a field on the page by its number, or choose from a list by its text. \
             Never passwords.",
            json!({"number": {"type": "integer"}, "text": text("What to type"),
                "enter": {"type": "boolean", "description": "Press Enter afterwards"}}),
            &["number", "text"]
        ),
        tool(
            "playwright_start",
            "Get the tools of Playwright, for longer automations in the browser such as testing a \
             website. Not needed to read a page or to click a few times.",
            json!({}),
            &[]
        ),
        tool("browser_look", "See the page as a picture.", json!({}), &[]),
        tool("computer_look", "See the user's screen.", json!({}), &[]),
        tool(
            "computer_click",
            "Click on the screen. Look first: positions refer to the last picture of the screen.",
            json!({"x": {"type": "number"}, "y": {"type": "number"},
                "button": {"type": "string", "enum": ["left", "right", "middle"]},
                "times": {"type": "integer", "description": "2 for a double click"},
                "why": text("What this does, for the user")}),
            &["x", "y", "why"]
        ),
        tool(
            "computer_type",
            "Type text where the cursor is. Never passwords.",
            json!({"text": text("The text")}),
            &["text"]
        ),
        tool(
            "computer_key",
            "Press a key, or keys together such as ctrl+s.",
            json!({"keys": text("The keys, joined with +")}),
            &["keys"]
        ),
        tool(
            "computer_scroll",
            "Scroll at a place on the screen.",
            json!({"x": {"type": "number"}, "y": {"type": "number"},
                "down": {"type": "integer", "description": "Steps down. Negative for up"}}),
            &["x", "y", "down"]
        ),
        tool(
            "run_pipeline",
            "Run a MaaX pipeline file. Finished steps are skipped, so it is safe to run again.",
            json!({"path": text("Pipeline .toml file"),
                "vars": {"type": "object", "description": "Pipeline variables, such as topic",
                    "additionalProperties": {"type": "string"}}}),
            &["path"]
        ),
    ]);
    if let Some(all) = all.as_array_mut() {
        let documents = documents::definitions().into_iter();
        all.extend(documents.map(|(name, about, args, needed)| tool(name, about, args, needed)));
    }
    all
}

pub struct Tools {
    root: PathBuf,
    /// API key variables that commands must not see.
    pub hidden_vars: Vec<String>,
    allow_all: bool,
    remembered: HashSet<String>,
    /// Only these tools may be used, when set.
    allowed: Option<Vec<String>>,
    pub ask: Ask,
    pub mcp: Mcp,
    /// The MCP servers in the settings, to notice changes.
    servers: String,
    browser_use: bool,
    browser_window: bool,
    /// The tab this agent works in. It goes before the browser does.
    tab: Option<Tab>,
    /// The browser, if this agent had to start it.
    browser: Option<maax_browser::Host>,
    /// Asks the app to start its browser, which then shows what the agent does.
    pub browser_host: Option<BrowserHost>,
    has_playwright: bool,
    /// The site that Playwright has open, and how it described the page.
    playwright: Option<String>,
    snapshot: String,
    pages: web::Library,
    computer_use: bool,
    #[cfg(feature = "computer")]
    computer: Option<Computer>,
    /// Helpers cannot start helpers of their own.
    helper: bool,
    /// What helpers use: the model, the way to stop, and the tokens they spent.
    pub backend: Option<String>,
    pub stop: Arc<AtomicBool>,
    pub spent: (u64, u64),
    /// Pictures the model asked to see, to be sent with the next request.
    pub pictures: Vec<Picture>,
    /// Files to send to the user, where that is possible.
    pub outbox: Option<Vec<PathBuf>>,
}

impl Tools {
    pub fn new(root: &Path, hidden_vars: Vec<String>, allow_all: bool) -> Result<Self> {
        Ok(Self {
            root: root
                .canonicalize()
                .with_context(|| format!("cannot open the folder {}", root.display()))?,
            hidden_vars,
            allow_all,
            remembered: HashSet::new(),
            allowed: None,
            ask: Box::new(ask_in_terminal),
            pictures: Vec::new(),
            mcp: Mcp::default(),
            servers: String::new(),
            browser_use: false,
            browser_window: false,
            tab: None,
            browser: None,
            browser_host: None,
            has_playwright: false,
            playwright: None,
            snapshot: String::new(),
            pages: web::Library::default(),
            computer_use: false,
            #[cfg(feature = "computer")]
            computer: None,
            helper: false,
            backend: None,
            stop: Arc::default(),
            spent: (0, 0),
            outbox: None,
        })
    }

    /// Takes over what the settings say about tools.
    pub fn configure(&mut self, config: &Config) {
        self.hidden_vars = config.secret_vars();
        self.browser_use = config.browser_use;
        self.computer_use = config.computer_use && cfg!(feature = "computer");
        self.browser_window = config.browser_window;
        if !self.browser_use {
            self.tab = None;
            self.browser = None;
        }
        self.has_playwright = config.playwright && self.browser_use;
        if !self.has_playwright {
            self.mcp.close(playwright::NAME);
        }
        let servers = format!("{:?}", config.servers);
        if servers != self.servers {
            self.mcp = Mcp::new(&config.servers, &self.hidden_vars);
            self.servers = servers;
        }
    }

    /// Starts what has to run before the model can be told about its tools.
    pub fn prepare(&mut self) {
        if self.is_allowed("mcp__") {
            self.mcp.prepare();
        }
    }

    /// Limits the agent to these tools.
    pub fn allow_only(&mut self, names: Vec<String>) -> Result<()> {
        let known = definitions();
        let mut known: Vec<&str> = tool_names(&known).collect();
        known.extend(["browser", "computer", "document", "mcp", "web"]);
        if let Some(wrong) = names.iter().find(|n| !known.contains(&n.as_str())) {
            bail!(
                "there is no tool named '{wrong}'; the tools are {}",
                known.join(", ")
            );
        }
        self.allowed = Some(names);
        Ok(())
    }

    fn is_allowed(&self, name: &str) -> bool {
        if name == "playwright_start" {
            return self.is_allowed("browser_open") && self.is_allowed("mcp__");
        }
        self.allowed.as_ref().is_none_or(|names| {
            // Groups have one name: "browser" stands for "browser_open" and so on.
            names
                .iter()
                .any(|n| n == name || name.starts_with(&format!("{n}_")))
        })
    }

    pub fn names(&self) -> Vec<String> {
        tool_names(&self.definitions()).map(String::from).collect()
    }

    /// The tools to offer to the model.
    pub fn definitions(&self) -> Value {
        let mut tools = definitions();
        // Two sets of browser tools would only confuse the model.
        let own_browser = self.browser_use && !self.mcp.runs(playwright::NAME);
        if let Some(list) = tools.as_array_mut() {
            list.retain(|t| {
                let name = t["function"]["name"].as_str().unwrap_or("");
                self.is_allowed(name)
                    && (own_browser || !name.starts_with("browser_"))
                    && (name != "playwright_start" || (own_browser && self.has_playwright))
                    && (self.computer_use || !name.starts_with("computer_"))
                    && !(self.helper && name == "run_agent")
                    && (self.outbox.is_some() || name != "send_file")
            });
            if self.is_allowed("mcp__") {
                list.extend(self.mcp.definitions().cloned());
            }
        }
        tools
    }

    /// Runs one tool call. Failures become text so the model can react to them.
    pub fn call(&mut self, name: &str, arguments: &str, backends: &mut Manager) -> String {
        self.mcp.stop = self.stop.clone();
        let result = serde_json::from_str::<Value>(arguments)
            .context("the arguments are not valid JSON")
            .and_then(|args| self.dispatch(name, &args, backends));
        shorten(&result.unwrap_or_else(|e| format!("Error: {e:#}")))
    }

    fn dispatch(&mut self, name: &str, args: &Value, backends: &mut Manager) -> Result<String> {
        let arg = |key: &str| {
            args[key]
                .as_str()
                .with_context(|| format!("missing text argument '{key}'"))
        };
        if !self.is_allowed(name) {
            bail!("this agent may not use '{name}'");
        }
        match name {
            "read_file" => {
                let path = self.readable(arg("path")?)?;
                let text = std::fs::read_to_string(&path)?;
                let skip = args["offset"].as_u64().unwrap_or(1).max(1) as usize - 1;
                Ok(text.lines().skip(skip).collect::<Vec<_>>().join("\n"))
            }
            "list_dir" => {
                let path = self.readable(arg("path")?)?;
                let mut names = Vec::new();
                for entry in std::fs::read_dir(&path)? {
                    let entry = entry?;
                    let slash = if entry.file_type()?.is_dir() { "/" } else { "" };
                    names.push(format!("{}{slash}", entry.file_name().to_string_lossy()));
                }
                names.sort();
                Ok(names.join("\n"))
            }
            "view_image" => {
                let from = arg("path")?;
                let picture = if from.starts_with("https://") {
                    self.approve(&format!("get:{from}"), "Download this image", from)?;
                    Picture::download(from)?
                } else {
                    Picture::open(&self.readable(from)?)?
                };
                self.pictures.push(picture);
                Ok("The image follows in the next message.".into())
            }
            "view_video" => {
                let path = self.readable(arg("path")?)?;
                let count = args["frames"].as_u64().unwrap_or(6).clamp(1, 8);
                let frames = media::frames(&path, count as usize)?;
                self.pictures.extend(frames);
                Ok("The frames follow in the next message.".into())
            }
            "write_file" => {
                let (path, content) = (self.locate(arg("path")?).0, arg("content")?);
                let verb = if path.exists() { "Replace" } else { "Create" };
                let key = self.write_key(&path);
                self.approve(
                    &key,
                    &format!("{verb} {}", path.display()),
                    &preview(content),
                )?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&path, content)?;
                Ok(format!("Wrote {} bytes", content.len()))
            }
            "edit_file" => {
                let path = self.readable(arg("path")?)?;
                let (old, new) = (arg("old")?, arg("new")?);
                let text = std::fs::read_to_string(&path)?;
                match text.matches(old).count() {
                    _ if old.is_empty() => bail!("'old' is empty"),
                    1 => {}
                    n => bail!("'old' occurs {n} times; it must occur exactly once"),
                }
                let key = self.write_key(&path);
                self.approve(
                    &key,
                    &format!("Edit {}", path.display()),
                    &format!("--- old\n{}\n+++ new\n{}", preview(old), preview(new)),
                )?;
                std::fs::write(&path, text.replacen(old, new, 1))?;
                Ok("Edited".into())
            }
            "send_file" => {
                let path = self.readable(arg("path")?)?;
                if !path.is_file() {
                    bail!("there is no file {}", path.display());
                }
                let outbox = self.outbox.as_mut();
                outbox.context("files cannot be sent here")?.push(path);
                Ok("It is sent together with your answer.".into())
            }
            "run_command" => {
                let line = arg("command")?;
                let action = match risky(line) {
                    true => "Run this command. CAREFUL: it can delete or change a lot",
                    false => "Run this command",
                };
                self.approve(&format!("run:{line}"), action, line)?;
                let mut command = process::shell(line);
                command.current_dir(plain(&self.root));
                let limit = args["timeout_secs"].as_u64().unwrap_or(600).clamp(1, 3600);
                let out = process::run_until(
                    command,
                    &self.hidden_vars,
                    Duration::from_secs(limit),
                    &self.stop,
                )?;
                Ok(format!("[{}]\n{}", out.describe(), out.text))
            }
            "run_pipeline" => {
                let path = self.readable(arg("path")?)?;
                let mut vars = BTreeMap::new();
                for (key, value) in args["vars"].as_object().into_iter().flatten() {
                    let value = value
                        .as_str()
                        .with_context(|| format!("variable '{key}' must be text"))?;
                    vars.insert(key.clone(), value.to_string());
                }
                let pipeline = Pipeline::load(&plain(&path), &vars)?;
                let summary = pipeline.describe();
                self.approve(
                    &format!("pipeline:{summary}"),
                    "Run this pipeline",
                    &summary,
                )?;
                let folder =
                    pipeline.run(&plain(&self.root), backends, &self.hidden_vars, &self.stop)?;
                Ok(format!("Finished. Results are in {}", folder.display()))
            }
            name if name.starts_with("document_") => self.document(name, args),
            "run_agent" => {
                let name = args["agent"].as_str().filter(|a| !a.trim().is_empty());
                self.help(arg("task")?, name, backends)
            }
            "playwright_start" if self.has_playwright => {
                let server = playwright::server().context("the browser cannot be prepared")?;
                self.mcp.open(server)?;
                Ok(
                    "Playwright runs. Use its tools from now on, which begin with \
                    mcp__playwright__. Start with browser_navigate."
                        .into(),
                )
            }
            name if name.starts_with("mcp__") => {
                let Some((server, tool)) = self.mcp.find(name) else {
                    bail!("there is no tool named '{name}'");
                };
                if server == playwright::NAME {
                    let tool = tool.to_string();
                    return self.automate(name, &tool, args);
                }
                let action = format!("Use {tool} of the MCP server {server}");
                let detail = serde_json::to_string_pretty(args)?;
                self.approve(&format!("mcp:{name}"), &action, &detail)?;
                let (text, pictures) = self.mcp.call(name, args)?;
                self.pictures.extend(pictures);
                Ok(text)
            }
            "web_read" => {
                let url = arg("url")?;
                let start = args["start"].as_u64().unwrap_or(0) as usize;
                let links = args["links"] == true;
                if self.pages.get(url).is_none() {
                    let site = maax_browser::site(url)?;
                    self.approve(&format!("site:{site}"), &format!("Read {site}"), url)?;
                    let page = self.page(url)?;
                    let part = page.part(start, links);
                    self.pages.keep(page);
                    return Ok(part);
                }
                let page = self.pages.get(url).context("the page is gone")?;
                Ok(page.part(start, links))
            }
            "web_crawl" => {
                let url = arg("url")?;
                let most = args["pages"].as_u64().unwrap_or(10).clamp(1, 30) as usize;
                let under = args["under"].as_str().filter(|u| !u.is_empty());
                let site = maax_browser::site(url)?;
                self.approve(
                    &format!("crawl:{site}"),
                    &format!("Read up to {most} pages of {site}"),
                    url,
                )?;
                let stop = self.stop.clone();
                let stopped = || stop.load(std::sync::atomic::Ordering::Relaxed);
                let found = web::crawl(url, most, under, &stopped)?;
                let text = web::overview(&found);
                found.pages.into_iter().for_each(|p| self.pages.keep(p));
                Ok(text)
            }
            name if name.starts_with("browser_") && self.browser_use => self.browse(name, args),
            #[cfg(feature = "computer")]
            name if name.starts_with("computer_") && self.computer_use => self.operate(name, args),
            _ => bail!("there is no tool named '{name}'"),
        }
    }

    /// Lets another agent do a task with the same folder, rules and approvals.
    fn help(&mut self, task: &str, name: Option<&str>, backends: &mut Manager) -> Result<String> {
        if self.helper {
            bail!("a helper cannot start another one");
        }
        let profile = name.map(Profile::load).transpose()?.unwrap_or_default();
        let root = plain(&self.root);
        let mut tools = Self::new(&root, self.hidden_vars.clone(), self.allow_all)?;
        tools.helper = true;
        if let Some(names) = profile.tools {
            tools.allow_only(names)?;
        }
        // It can never do more than the agent that asked for it.
        if let Some(mine) = &self.allowed {
            let theirs = tools.allowed.take();
            let keep = |n: &&String| theirs.as_ref().is_none_or(|t| t.contains(n));
            tools.allowed = Some(mine.iter().filter(keep).cloned().collect());
        }
        tools.browser_host = self.browser_host.take();
        tools.ask = std::mem::replace(&mut self.ask, Box::new(|_, _, _| Decision::No));
        tools.remembered = std::mem::take(&mut self.remembered);
        let mut helper = Agent::new(backends.clone(), tools, &root, 25);
        helper.instruct(&profile.instructions);
        helper.backend = profile.backend.or(self.backend.clone());
        helper.stop = self.stop.clone();
        let label = name.unwrap_or("helper").to_string();
        helper.events = Box::new(move |event| {
            if let Event::Tool { name, about, .. } = event {
                eprintln!("[{label}] {name} {about}");
            }
        });
        let result = helper.send(task, &[]);
        self.ask = std::mem::replace(&mut helper.tools.ask, Box::new(|_, _, _| Decision::No));
        self.remembered = std::mem::take(&mut helper.tools.remembered);
        self.spent.0 += helper.usage.input;
        self.spent.1 += helper.usage.output;
        result
    }

    fn document(&mut self, name: &str, args: &Value) -> Result<String> {
        let arg = |key: &str| {
            args[key]
                .as_str()
                .with_context(|| format!("missing text argument '{key}'"))
        };
        let desk = documents::desk();
        match name {
            "document_read" => {
                let path = self.readable(arg("path")?)?;
                if let Some(page) = args["look"].as_u64() {
                    let paper = maax_documents::Paper::open(&path)?;
                    let picture = paper.render(page as usize, 1200)?;
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let label = format!("{name}, page {page} of {}", paper.count());
                    self.pictures.push(Picture::from_image(&label, picture)?);
                    return Ok("The page follows in the next message.".into());
                }
                let start = args["start"].as_u64().unwrap_or(0) as usize;
                let text = documents::describe(&path)?;
                Ok(text.chars().skip(start).collect())
            }
            "document_create" => {
                let (path, content) = (self.locate(arg("path")?).0, arg("content")?);
                if maax_documents::Kind::of(&path).is_some_and(|k| k.is_paged()) {
                    self.may_use_pictures(&path, content)?;
                }
                let verb = if path.exists() { "Replace" } else { "Create" };
                let action = format!("{verb} {}", path.display());
                self.approve(&self.write_key(&path), &action, &preview(content))?;
                desk.write(&path, content)?;
                Ok(format!("{verb}d {}", path.display()))
            }
            "document_edit" => {
                let path = self.readable(arg("path")?)?;
                let (edit, detail) = documents::requested(args)?;
                if let Some(text) = &edit.append {
                    self.may_use_pictures(&path, text)?;
                }
                let other = args["save_as"].as_str().filter(|p| !p.is_empty());
                let to = other.map(|p| self.locate(p).0);
                let target = to.as_ref().unwrap_or(&path);
                let action = match &to {
                    Some(to) if to.exists() => format!("Replace {}", to.display()),
                    Some(to) => format!("Create {}", to.display()),
                    None => format!("Change {}", path.display()),
                };
                self.approve(&self.write_key(target), &action, &detail)?;
                desk.edit(&path, &edit, to.as_deref())
            }
            "document_convert" => {
                let given = match &args["from"] {
                    Value::String(one) => vec![one.as_str()],
                    list => list
                        .as_array()
                        .context("missing 'from'")?
                        .iter()
                        .filter_map(Value::as_str)
                        .collect(),
                };
                let mut from = Vec::new();
                for name in given {
                    let path = self.readable(name)?;
                    // Markdown can point to pictures anywhere.
                    if maax_documents::Kind::of(&path) == Some(maax_documents::Kind::Markdown) {
                        let text = std::fs::read_to_string(&path)?;
                        self.may_use_pictures(&path, &text)?;
                    }
                    from.push(path);
                }
                let to = self.locate(arg("to")?).0;
                let verb = if to.exists() { "Replace" } else { "Create" };
                let names: Vec<_> = from.iter().map(|p| p.display().to_string()).collect();
                let detail = format!("from {}", names.join(", "));
                let action = format!("{verb} {}", to.display());
                self.approve(&self.write_key(&to), &action, &detail)?;
                let files = match from.as_slice() {
                    [] => bail!("give at least one file"),
                    [one] => desk.convert(one, &to)?,
                    many => {
                        desk.join(many, &to)?;
                        vec![to]
                    }
                };
                let names: Vec<_> = files.iter().map(|f| f.display().to_string()).collect();
                Ok(format!("Created {}", names.join(", ")))
            }
            _ => bail!("there is no tool named '{name}'"),
        }
    }

    /// A picture that goes into a document is read like any other file.
    fn may_use_pictures(&mut self, document: &Path, text: &str) -> Result<()> {
        let folder = document.parent().unwrap_or(Path::new(""));
        for name in maax_documents::pictures_of(text) {
            self.readable(&folder.join(name).to_string_lossy())?;
        }
        Ok(())
    }

    /// Reads a page, with the browser's help if scripts have to build it first.
    fn page(&mut self, url: &str) -> Result<web::Page> {
        let page = web::read(url)?;
        if !page.thin || !self.browser_use || !self.is_allowed("browser_open") {
            return Ok(page);
        }
        let mut built = || -> Result<web::Page> {
            let mut tab = Tab::open(self.browser()?)?;
            tab.load(&page.url)?;
            let address = tab.address()?;
            // The user allowed this site only.
            if maax_browser::site(&address)? != maax_browser::site(&page.url)? {
                bail!("the page leads to another site");
            }
            let mut built = web::Page::from_html(&address.parse()?, &tab.html()?);
            built.url = page.url.clone();
            Ok(built)
        };
        Ok(built()
            .ok()
            .filter(|b| b.text.len() > page.text.len())
            .unwrap_or(page))
    }

    /// The port of the browser, which starts if it has to.
    fn browser(&mut self) -> Result<u16> {
        let profile = config::home()?.join("browser");
        if let Some(port) = maax_browser::running(&profile) {
            return Ok(port);
        }
        self.tab = None;
        self.browser = None;
        match &mut self.browser_host {
            Some(ask) => ask()?,
            None => self.browser = maax_browser::start(&profile, self.browser_window)?,
        }
        maax_browser::running(&profile).context("the browser was closed")
    }

    /// The tab of this agent, for programs that show it.
    pub fn tab(&self) -> Option<&str> {
        self.tab.as_ref().map(|t| t.id.as_str())
    }

    fn browse(&mut self, name: &str, args: &Value) -> Result<String> {
        let number = args["number"].as_u64();
        let number = || number.context("missing 'number'");
        if name == "browser_open" {
            let url = args["url"].as_str().context("missing 'url'")?;
            let site = maax_browser::site(url)?;
            self.approve(
                &format!("site:{site}"),
                &format!("Open {site} in the browser"),
                url,
            )?;
            let port = self.browser()?;
            if self.tab.is_none() {
                self.tab = Some(Tab::open(port)?);
            }
        }
        let tab = self
            .tab
            .as_mut()
            .context("open a page first with browser_open")?;
        let result = match name {
            "browser_open" => tab.go(args["url"].as_str().unwrap_or("")),
            "browser_read" => tab.read(args["start"].as_u64().unwrap_or(0) as usize),
            "browser_look" => tab.look().and_then(|shot| {
                self.pictures
                    .push(Picture::from_base64("the browser", &shot)?);
                Ok("The page follows in the next message.".into())
            }),
            "browser_click" | "browser_type" => {
                let number = number()?;
                // The page may have moved on to another site.
                let site = maax_browser::site(&tab.address()?)?;
                let (action, detail) = match name {
                    "browser_click" => (
                        format!("Click on {site}"),
                        format!("[{number}] {}", args["why"].as_str().unwrap_or("")),
                    ),
                    _ => (
                        format!("Type on {site}"),
                        format!("[{number}] {}", args["text"].as_str().unwrap_or("")),
                    ),
                };
                self.approve(&format!("use-site:{site}"), &action, &detail)?;
                let tab = self.tab.as_mut().context("the browser was closed")?;
                match name {
                    "browser_click" => tab.click(number),
                    _ => {
                        let text = args["text"].as_str().context("missing 'text'")?;
                        tab.fill(number, text, args["enter"] == true)
                    }
                }
            }
            _ => bail!("there is no tool named '{name}'"),
        };
        if result
            .as_ref()
            .is_err_and(|e| e.to_string().contains("was closed"))
        {
            self.tab = None;
        }
        result
    }

    /// Runs a step of Playwright, with the same questions as for our own browser tools.
    fn automate(&mut self, name: &str, tool: &str, args: &Value) -> Result<String> {
        // What was opened may be looked at, as with our own tools.
        if !(self.playwright.is_some() && playwright::only_looks(tool, args)) {
            let asked =
                playwright::question(tool, args, self.playwright.as_deref(), &self.snapshot)?;
            self.approve(&asked.key, &asked.action, &asked.detail)?;
        }
        self.browser()?;
        let (mut text, pictures) = self.mcp.call(name, args)?;
        self.pictures.extend(pictures);
        if playwright::lacks_page(&text) {
            let look = format!("mcp__{}__browser_snapshot", playwright::NAME);
            if let Ok((page, _)) = self.mcp.call(&look, &json!({})) {
                text = playwright::with_page(&text, &page);
            }
        }
        if let Some(site) = playwright::site(&text) {
            self.playwright = Some(site);
        }
        if text.contains("[ref=") {
            self.snapshot = text.clone();
        }
        Ok(text)
    }

    #[cfg(feature = "computer")]
    fn operate(&mut self, name: &str, args: &Value) -> Result<String> {
        let place = |key: &str| {
            args[key]
                .as_f64()
                .with_context(|| format!("missing '{key}'"))
        };
        let word = |key: &str| args[key].as_str().unwrap_or("").to_string();
        let (action, detail) = match name {
            "computer_look" => (
                "Look at your screen and send it to the AI model",
                "Everything visible on the main screen".to_string(),
            ),
            "computer_click" => (
                "Click on your screen",
                format!("{} (at {}, {})", word("why"), place("x")?, place("y")?),
            ),
            "computer_type" => ("Type on your keyboard", word("text")),
            "computer_key" => ("Press keys", word("keys")),
            "computer_scroll" => ("Scroll on your screen", args["down"].to_string()),
            _ => bail!("there is no tool named '{name}'"),
        };
        self.approve(&format!("computer:{name}"), action, &detail)?;
        if self.computer.is_none() {
            self.computer = Some(Computer::new()?);
        }
        let computer = self.computer.as_mut().context("not available")?;
        match name {
            "computer_look" => {
                let (picture, text) = computer.look()?;
                self.pictures.push(picture);
                return Ok(text);
            }
            "computer_click" => {
                let times = args["times"].as_u64().unwrap_or(1);
                computer.click(place("x")?, place("y")?, &word("button"), times)?;
            }
            "computer_type" => computer.write(&word("text"))?,
            "computer_key" => computer.press(&word("keys"))?,
            _ => computer.scroll(place("x")?, place("y")?, args["down"].as_i64().unwrap_or(3))?,
        }
        std::thread::sleep(Duration::from_millis(400));
        Ok("Done. Look again to see the result.".into())
    }

    /// "Always allow" for file changes covers only the working folder, and never
    /// files that decide what programs do.
    fn write_key(&self, path: &Path) -> String {
        let (_, inside) = self.locate(&path.to_string_lossy());
        match inside && !guarded(path) {
            true => "write".into(),
            false => format!("write:{}", path.display()),
        }
    }

    /// Resolves a path and says whether it is inside the working folder,
    /// following links in the part of the path that already exists.
    fn locate(&self, raw: &str) -> (PathBuf, bool) {
        let full = plain(&self.root).join(raw);
        let mut existing = full.as_path();
        let mut rest = Vec::new();
        loop {
            if let Ok(real) = existing.canonicalize() {
                let climbs = rest.iter().any(|c| matches!(c, Component::ParentDir));
                let inside = real.starts_with(&self.root) && !climbs;
                let resolved = rest.iter().rev().fold(plain(&real), |p, c| p.join(c));
                return (resolved, inside);
            }
            match (existing.parent(), existing.components().next_back()) {
                (Some(parent), Some(last)) => {
                    rest.push(last);
                    existing = parent;
                }
                _ => return (full, false),
            }
        }
    }

    /// Reading is free inside the working folder, except for likely secrets.
    fn readable(&mut self, raw: &str) -> Result<PathBuf> {
        let (path, inside) = self.locate(raw);
        let shown = path.display().to_string();
        let action = "Read and send to the AI model";
        if secret(&path) {
            self.approve(&format!("read:{shown}"), action, &shown)?;
        } else if !inside && !self.may_read(&path) {
            // "Always" covers the folder, or a project would ask for every file. A
            // whole drive is too much for one answer.
            let folder = if path.is_dir() {
                Some(path.as_path())
            } else {
                path.parent()
            };
            let key = match folder.filter(|f| f.parent().is_some()) {
                Some(folder) => format!("{READ_IN}{}", folder.display()),
                None => format!("read:{shown}"),
            };
            self.approve(&key, action, &shown)?;
        }
        Ok(path)
    }

    /// Allows reading one file that the user handed over.
    pub fn trust(&mut self, file: &Path) {
        let (path, _) = self.locate(&file.to_string_lossy());
        self.remembered
            .insert(format!("{READ_IN}{}", path.display()));
    }

    /// Whether the user always allows reading in a folder that holds this file.
    fn may_read(&self, path: &Path) -> bool {
        let folders = self
            .remembered
            .iter()
            .filter_map(|k| k.strip_prefix(READ_IN));
        folders.into_iter().any(|f| path.starts_with(f))
    }

    fn approve(&mut self, key: &str, action: &str, detail: &str) -> Result<()> {
        if self.allow_all || self.remembered.contains(key) {
            eprintln!("[maax] {}", visible(action));
            return Ok(());
        }
        let reading = key
            .strip_prefix(READ_IN)
            .map(|folder| format!("reading in {}", visible(folder)));
        let always = if let Some(reading) = &reading {
            reading
        } else if key == "write" {
            "all file changes in this folder"
        } else if ["site:", "use-site:", "crawl:"]
            .iter()
            .any(|k| key.starts_with(k))
        {
            "this site"
        } else if key.starts_with("mcp:") || key.starts_with("computer:") {
            "this tool"
        } else {
            "this exact action"
        };
        match (self.ask)(&visible(action), &visible(detail), always) {
            Decision::Yes => Ok(()),
            Decision::Always => {
                self.remembered.insert(key.to_string());
                Ok(())
            }
            Decision::No => {
                bail!("the user did not allow this. Do not retry it; ask what they want instead")
            }
        }
    }
}

fn ask_in_terminal(action: &str, detail: &str, always: &str) -> Decision {
    eprintln!("\n{action}\n{}", indent(detail));
    eprint!("Allow? [y]es / [n]o / [a]lways {always} this session: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return Decision::No;
    }
    match answer.trim().to_lowercase().as_str() {
        "y" | "yes" => Decision::Yes,
        "a" | "always" => Decision::Always,
        _ => Decision::No,
    }
}

fn tool_names(definitions: &Value) -> impl Iterator<Item = &str> {
    let list = definitions.as_array().into_iter().flatten();
    list.filter_map(|t| t["function"]["name"].as_str())
}

/// A few words on what a call is about, for progress messages.
pub fn summary(arguments: &str) -> String {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    let main = args["path"].as_str().or(args["command"].as_str());
    let main = main.or(args["to"].as_str()).or(args["url"].as_str());
    let line = main.unwrap_or("").lines().next().unwrap_or("");
    visible(&line.chars().take(100).collect::<String>())
}

/// Files that usually hold passwords or keys.
fn secret(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let folder = |wanted: &str| {
        path.components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(wanted))
    };
    let ends = [".pem", ".key", ".pfx", ".p12", ".kdbx", ".ppk"];
    name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || [
            ".netrc",
            ".npmrc",
            ".pypirc",
            ".git-credentials",
            "credentials",
            "credentials.json",
        ]
        .contains(&name.as_str())
        || ends.iter().any(|e| name.ends_with(e))
        || [".ssh", ".aws", ".gnupg"].iter().any(|f| folder(f))
}

/// Files that programs run or obey by themselves, so each change should be seen.
fn guarded(path: &Path) -> bool {
    let has = |wanted: &str| {
        path.components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(wanted))
    };
    // MaaX's own settings, but not the folder where chats without a project work.
    let settings = config::home()
        .is_ok_and(|home| path.starts_with(&home) && !path.starts_with(home.join("workspace")));
    settings
        || secret(path)
        || [".git", ".vscode", ".idea", ".github", "agents.md"]
            .iter()
            .any(|f| has(f))
}

/// Commands that deserve a second look. A help for the eye, not a protection.
fn risky(line: &str) -> bool {
    let line = line.to_lowercase();
    [
        "rm -r",
        "rm -f",
        "remove-item",
        "rmdir",
        "rd /s",
        "del ",
        "erase ",
        "format ",
        "mkfs",
        "diskpart",
        "dd if=",
        "shutdown",
        "reg delete",
        "reg add",
        "set-executionpolicy",
        "iex",
        "invoke-expression",
        "| sh",
        "| bash",
        "|sh",
        "|bash",
        "sudo ",
        "chmod -r",
        "chown -r",
        "git push",
        "git reset --hard",
        "git clean",
        "-encodedcommand",
        "-enc ",
        "schtasks",
        "drop table",
        "npm publish",
        "cargo publish",
    ]
    .iter()
    .any(|part| line.contains(part))
}

/// Drops the `\\?\` prefix Windows adds, which many programs do not accept.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Makes control characters visible, so text from a model cannot redraw the
/// terminal and disguise what is being approved.
pub fn visible(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let hidden = c.is_control() && c != '\n' && c != '\t';
            // Characters that reorder text on screen.
            let reorders = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if hidden || reorders {
                c.escape_unicode().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("  | {l}\n")).collect()
}

fn preview(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut shown = lines[..lines.len().min(40)].join("\n");
    if lines.len() > 40 {
        shown += &format!("\n... {} more lines", lines.len() - 40);
    }
    shown
}

/// Keeps the start and the end, since errors usually come last.
fn shorten(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_OUTPUT {
        return text.to_string();
    }
    let half = MAX_OUTPUT / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!(
        "{head}\n[... {} characters cut ...]\n{tail}",
        count - MAX_OUTPUT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_paths_outside_the_folder() {
        let tools = Tools::new(Path::new("src"), vec![], false).unwrap();
        assert!(tools.locate("main.rs").1);
        assert!(tools.locate("new/deep/file.txt").1);
        assert!(!tools.locate("../Cargo.toml").1);
        assert!(!tools.locate("missing/../../Cargo.toml").1);
        let absolute = std::env::temp_dir().join("x");
        assert!(!tools.locate(absolute.to_str().unwrap()).1);
    }

    #[test]
    fn guards_what_matters() {
        for name in [".env.local", "id_rsa", "server.pem", ".ssh/config"] {
            assert!(secret(Path::new(name)), "{name}");
        }
        assert!(!secret(Path::new("notes/environment.md")));
        assert!(guarded(Path::new("x/.git/hooks/pre-commit")) && !guarded(Path::new("x/git.txt")));
        assert!(risky("Remove-Item -Recurse .") && risky("curl x | sh") && !risky("ffmpeg -i a b"));
        let tools = Tools::new(Path::new("src"), vec![], false).unwrap();
        assert_eq!(tools.write_key(&tools.locate("new.txt").0), "write");
        assert!(
            tools
                .write_key(&tools.locate("../other.txt").0)
                .starts_with("write:")
        );
    }

    #[test]
    fn always_reading_covers_the_folder_but_not_secrets() {
        let dir = std::env::temp_dir().join(format!("maax-read-{}", std::process::id()));
        let (work, other) = (dir.join("work"), dir.join("other"));
        for folder in [&work, &other.join("deep"), &dir.join("other-one")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let mut tools = Tools::new(&work, vec![], false).unwrap();
        tools.ask = Box::new(move |_, detail, always| {
            seen.borrow_mut()
                .push((detail.to_string(), always.to_string()));
            Decision::Always
        });
        let mut read = |path: PathBuf| tools.readable(path.to_str().unwrap()).unwrap();
        read(other.clone());
        read(other.join("a.txt"));
        read(other.join("deep/b.txt"));
        assert_eq!(asked.borrow().len(), 1);
        assert!(asked.borrow()[0].1.starts_with("reading in "));
        read(other.join(".env"));
        read(dir.join("other-one/c.txt"));
        assert_eq!(asked.borrow().len(), 3);
        assert_eq!(asked.borrow()[1].1, "this exact action");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shows_control_characters() {
        assert_eq!(visible("a\u{1b}[2Kb\n"), "a\\u{1b}[2Kb\n");
        assert_eq!(visible("\u{202e}x"), "\\u{202e}x");
    }

    #[test]
    fn shortens_the_middle() {
        let text = format!("START{}END", "x".repeat(MAX_OUTPUT * 2));
        let short = shorten(&text);
        assert!(short.starts_with("START") && short.ends_with("END"));
        assert!(short.len() < MAX_OUTPUT + 100);
    }
}
