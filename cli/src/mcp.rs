//! Model Context Protocol: tools from other programs and websites.
//!
//! Servers up to version 2025-11-25 begin with a handshake. From 2026-07-28 on
//! there is none, and every request names its version. Both kinds work.

use crate::backend::http;
use crate::media::Picture;
use crate::process::kill_tree;
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const HANDSHAKE_VERSION: &str = "2025-11-25";
const VERSION: &str = "2026-07-28";
/// Long, because a server may have to be downloaded first.
const START: Duration = Duration::from_secs(90);
const CALL: Duration = Duration::from_secs(300);

/// `[[mcp]]` in the settings.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub name: String,
    /// A program and its arguments.
    pub command: Option<Vec<String>>,
    /// Or the address of a server on the web.
    pub url: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The name of a saved key that a web server needs.
    pub key_name: Option<String>,
    #[serde(default)]
    pub paused: bool,
}

struct Tool {
    server: usize,
    /// Its name at the server.
    name: String,
    /// The name the model sees.
    public: String,
    definition: Value,
}

#[derive(Default)]
pub struct Mcp {
    servers: Vec<Server>,
    links: Vec<Option<Link>>,
    tools: Vec<Tool>,
    problems: Vec<String>,
    /// Whether we asked what this server offers.
    known: Vec<bool>,
    hidden_vars: Vec<String>,
    /// Set from outside to give up on a call.
    pub stop: Arc<AtomicBool>,
}

struct Link {
    wire: Wire,
    stop: Arc<AtomicBool>,
    /// Speaks the version without a handshake.
    modern: bool,
    next: u64,
}

enum Wire {
    Program {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<Value>,
    },
    Web {
        url: String,
        key: Option<String>,
        session: Option<String>,
    },
}

impl Mcp {
    pub fn new(servers: &[Server], hidden_vars: &[String]) -> Self {
        let servers: Vec<_> = servers.iter().filter(|s| !s.paused).cloned().collect();
        Self {
            links: servers.iter().map(|_| None).collect(),
            known: vec![false; servers.len()],
            hidden_vars: hidden_vars.to_vec(),
            servers,
            ..Self::default()
        }
    }

    /// Finds out what the servers offer, for the model. A server that was used before
    /// is not started for that: it starts when one of its tools is needed.
    pub fn prepare(&mut self) {
        for i in 0..self.servers.len() {
            if std::mem::replace(&mut self.known[i], true) {
                continue;
            }
            match remembered(&self.servers[i]) {
                Some(tools) => self.offer(i, &tools),
                None => drop(self.wake(i)),
            }
        }
    }

    /// Starts all servers, to see what they offer now.
    pub fn refresh(&mut self) {
        for i in 0..self.servers.len() {
            self.known[i] = true;
            let _ = self.wake(i);
        }
    }

    /// Adds a server and starts it.
    pub fn open(&mut self, server: Server) -> Result<()> {
        self.close(&server.name);
        self.servers.push(server);
        self.links.push(None);
        self.known.push(true);
        self.wake(self.servers.len() - 1)
    }

    /// Ends a server that was added last.
    pub fn close(&mut self, name: &str) {
        if self.servers.last().is_some_and(|s| s.name == name) {
            self.servers.pop();
            self.links.pop();
            self.known.pop();
            self.tools.retain(|t| t.server != self.servers.len());
        }
    }

    fn offer(&mut self, i: usize, tools: &[Value]) {
        self.tools.retain(|t| t.server != i);
        let server = &self.servers[i];
        let described = tools.iter().filter_map(|t| describe(i, server, t));
        self.tools.extend(described);
    }

    fn wake(&mut self, i: usize) -> Result<()> {
        if self.links[i].is_some() {
            return Ok(());
        }
        let server = &self.servers[i];
        let name = server.name.clone();
        eprintln!("[maax] starting the MCP server {name}");
        self.problems
            .retain(|p| !p.starts_with(&format!("{name}: ")));
        let begun = Link::open(server, &self.hidden_vars).and_then(|mut link| {
            let tools = link.tools()?;
            Ok((link, tools))
        });
        match begun {
            Ok((link, tools)) => {
                remember(server, &tools);
                self.links[i] = Some(link);
                self.offer(i, &tools);
                Ok(())
            }
            Err(error) => {
                let problem = format!("{name}: {error:#}");
                eprintln!("[maax] MCP {problem}");
                self.problems.push(problem);
                Err(error)
            }
        }
    }

    /// Whether this server was started and answers.
    pub fn runs(&self, name: &str) -> bool {
        let at = self.servers.iter().position(|s| s.name == name);
        at.is_some_and(|i| self.links.get(i).is_some_and(Option::is_some))
    }

    pub fn definitions(&self) -> impl Iterator<Item = &Value> {
        self.tools.iter().map(|t| &t.definition)
    }

    /// The server and the tool behind a name.
    pub fn find(&self, public: &str) -> Option<(&str, &str)> {
        let tool = self.tools.iter().find(|t| t.public == public)?;
        Some((&self.servers[tool.server].name, &tool.name))
    }

    pub fn call(&mut self, public: &str, arguments: &Value) -> Result<(String, Vec<Picture>)> {
        let find = |tools: &[Tool]| tools.iter().position(|t| t.public == public);
        let missing = || format!("there is no tool named '{public}'");
        let server = self.tools[find(&self.tools).with_context(missing)?].server;
        self.wake(server)?;
        // It may offer other tools than last time.
        let tool = &self.tools[find(&self.tools).with_context(missing)?];
        let link = self.links[tool.server]
            .as_mut()
            .context("the server is not running")?;
        link.stop = self.stop.clone();
        let request = json!({"name": tool.name, "arguments": arguments});
        let result = link.request("tools/call", request, CALL)?;
        let (mut texts, mut pictures) = (Vec::new(), Vec::new());
        for part in result["content"].as_array().into_iter().flatten() {
            match part["type"].as_str().unwrap_or("") {
                "text" => texts.push(part["text"].as_str().unwrap_or("").to_string()),
                "image" => {
                    let data = part["data"].as_str().unwrap_or("");
                    pictures.push(Picture::from_base64(&tool.name, data)?);
                    texts.push("[an image follows in the next message]".into());
                }
                "resource" => {
                    let text = part["resource"]["text"].as_str();
                    texts.push(text.unwrap_or("[a file that is not text]").to_string());
                }
                "resource_link" => texts.push(part["uri"].as_str().unwrap_or("").to_string()),
                kind => texts.push(format!("[{kind} is not supported]")),
            }
        }
        if texts.is_empty() && !result["structuredContent"].is_null() {
            texts.push(result["structuredContent"].to_string());
        }
        let text = texts.join("\n");
        if result["isError"] == true {
            bail!("{text}");
        }
        Ok((text, pictures))
    }

    /// One line per server, for showing.
    pub fn status(&self) -> Vec<(String, String)> {
        let row = |(i, s): (usize, &Server)| {
            let running = self.links.get(i).is_some_and(Option::is_some);
            let tools: Vec<_> = self
                .tools
                .iter()
                .filter(|t| t.server == i)
                .map(|t| t.name.as_str())
                .collect();
            let problem = self
                .problems
                .iter()
                .find(|p| p.starts_with(&format!("{}: ", s.name)));
            let state = match (running, problem) {
                (true, _) => format!("{} tools: {}", tools.len(), tools.join(", ")),
                (_, Some(problem)) => problem[s.name.len() + 2..].to_string(),
                _ if self.tools.iter().any(|t| t.server == i) => {
                    format!(
                        "starts when needed. {} tools: {}",
                        tools.len(),
                        tools.join(", ")
                    )
                }
                _ => "starts when needed".into(),
            };
            (s.name.clone(), state)
        };
        self.servers.iter().enumerate().map(row).collect()
    }
}

/// Where the tools of each server are kept, under a name that gives nothing away about
/// its settings.
fn notes(server: &Server) -> Option<(std::path::PathBuf, String)> {
    let about = format!(
        "{:?}",
        (&server.name, &server.command, &server.url, &server.env)
    );
    let name = Sha256::digest(about.as_bytes());
    let name: String = name.iter().take(16).map(|b| format!("{b:02x}")).collect();
    Some((crate::config::home().ok()?.join("mcp-tools.json"), name))
}

fn remembered(server: &Server) -> Option<Vec<Value>> {
    let (file, name) = notes(server)?;
    let all: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    all[name].as_array().cloned()
}

/// Without this, the server only starts earlier the next time.
fn remember(server: &Server, tools: &[Value]) {
    let Some((file, name)) = notes(server) else {
        return;
    };
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let mut all: Value = serde_json::from_str(&old).unwrap_or(json!({}));
    if !all.is_object() {
        all = json!({});
    }
    all[name] = json!(tools);
    let text = all.to_string();
    if text != old {
        let _ = file.parent().map(std::fs::create_dir_all);
        let temp = file.with_extension("tmp");
        let _ = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, &file));
    }
}

/// Turns a server's tool into one for the model. Names there allow few characters.
fn describe(server: usize, from: &Server, tool: &Value) -> Option<Tool> {
    let name = tool["name"].as_str()?;
    let safe = |text: &str| -> String {
        let keep = |c: char| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        };
        text.chars().map(keep).collect()
    };
    let public: String = format!("mcp__{}__{}", safe(&from.name), safe(name));
    let public: String = public.chars().take(64).collect();
    let about: String = tool["description"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(1000)
        .collect();
    let schema = match tool["inputSchema"].is_object() {
        true => tool["inputSchema"].clone(),
        false => json!({"type": "object", "properties": {}}),
    };
    Some(Tool {
        server,
        name: name.to_string(),
        definition: json!({"type": "function", "function": {
            "name": public, "description": about, "parameters": schema}}),
        public,
    })
}

impl Link {
    fn open(server: &Server, hidden_vars: &[String]) -> Result<Self> {
        let wire = match (&server.command, &server.url) {
            (Some(command), None) => Wire::program(command, &server.env, hidden_vars)?,
            (None, Some(url)) => {
                let local =
                    url.starts_with("http://localhost") || url.starts_with("http://127.0.0.1");
                if !url.starts_with("https://") && !local {
                    bail!("the address must start with https://");
                }
                let key = server.key_name.as_deref().and_then(crate::keys::get);
                Wire::Web {
                    url: url.clone(),
                    key,
                    session: None,
                }
            }
            _ => bail!("give either a command or a url"),
        };
        let mut link = Self {
            wire,
            stop: Arc::default(),
            modern: false,
            next: 1,
        };
        let hello = json!({"protocolVersion": HANDSHAKE_VERSION, "capabilities": {},
            "clientInfo": {"name": "maax", "version": env!("CARGO_PKG_VERSION")}});
        match link.request("initialize", hello, START) {
            Ok(_) => link.notify("notifications/initialized")?,
            // A server of the newer kind does not know that request.
            Err(error) if error.downcast_ref::<Refused>().is_some() => link.modern = true,
            Err(error) => return Err(error),
        }
        Ok(link)
    }

    fn tools(&mut self) -> Result<Vec<Value>> {
        let (mut tools, mut cursor) = (Vec::new(), Value::Null);
        // A server that never stops must not keep us here.
        for _ in 0..50 {
            let page = if cursor.is_null() {
                json!({})
            } else {
                json!({"cursor": cursor})
            };
            let result = self.request("tools/list", page, START)?;
            tools.extend(result["tools"].as_array().cloned().unwrap_or_default());
            cursor = result["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        Ok(tools)
    }

    fn request(&mut self, method: &str, mut params: Value, limit: Duration) -> Result<Value> {
        if self.modern {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": VERSION});
        }
        let id = self.next;
        self.next += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let modern = self.modern;
        let answer = self
            .wire
            .exchange(&message, id, modern, limit, &self.stop)?;
        if answer["error"].is_object() {
            let text = answer["error"]["message"]
                .as_str()
                .unwrap_or("unknown error");
            return Err(anyhow!(Refused(text.to_string())));
        }
        Ok(answer["result"].clone())
    }

    fn notify(&mut self, method: &str) -> Result<()> {
        let message = json!({"jsonrpc": "2.0", "method": method});
        match &mut self.wire {
            Wire::Program { stdin, .. } => {
                writeln!(stdin, "{message}")?;
                stdin.flush()?;
            }
            Wire::Web { .. } => drop(self.wire.post(&message, false, START)?),
        }
        Ok(())
    }
}

/// The server understood us and said no.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Refused {}

impl Wire {
    fn program(
        command: &[String],
        env: &BTreeMap<String, String>,
        hidden_vars: &[String],
    ) -> Result<Self> {
        let (program, arguments) = command.split_first().context("the command is empty")?;
        let begin = |program: &str| {
            let mut command = Command::new(program);
            command.args(arguments);
            for var in hidden_vars {
                command.env_remove(var);
            }
            command
                .envs(env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            command.spawn()
        };
        let mut child = match begin(program) {
            // On Windows, programs such as npx are scripts.
            Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => {
                begin(&format!("{program}.cmd"))
            }
            other => other,
        }
        .with_context(|| format!("cannot start '{program}'. Is it installed?"))?;
        let stdin = child.stdin.take().context("no way to talk to the server")?;
        let stdout = child.stdout.take().context("no way to hear the server")?;
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                // Some servers print other things too.
                if let Ok(message) = serde_json::from_str(&line)
                    && sender.send(message).is_err()
                {
                    return;
                }
            }
        });
        Ok(Self::Program {
            child,
            stdin,
            lines,
        })
    }

    fn exchange(
        &mut self,
        message: &Value,
        id: u64,
        modern: bool,
        limit: Duration,
        stop: &AtomicBool,
    ) -> Result<Value> {
        if let Self::Web { .. } = self {
            let answers = self.post(message, modern, limit)?;
            let ours = answers.into_iter().find(|a| a["id"] == id);
            return ours.context("the server sent no answer");
        }
        let Self::Program { stdin, lines, .. } = self else {
            bail!("not a program");
        };
        writeln!(stdin, "{message}").context("the server has stopped")?;
        stdin.flush()?;
        let end = Instant::now() + limit;
        loop {
            let answer = match lines.recv_timeout(Duration::from_millis(100)) {
                Ok(answer) => answer,
                Err(RecvTimeoutError::Timeout) if stop.load(Ordering::Relaxed) => {
                    bail!(crate::agent::STOPPED)
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < end => continue,
                Err(RecvTimeoutError::Timeout) => {
                    bail!("no answer within {} s", limit.as_secs())
                }
                Err(_) => bail!("the server has stopped"),
            };
            if answer["id"] == id && answer.get("method").is_none() {
                return Ok(answer);
            }
            // Requests to us: only "are you there?" is answered.
            if answer.get("method").is_some() && !answer["id"].is_null() {
                let reply = match answer["method"] == "ping" {
                    true => json!({"jsonrpc": "2.0", "id": answer["id"], "result": {}}),
                    false => json!({"jsonrpc": "2.0", "id": answer["id"],
                        "error": {"code": -32601, "message": "not supported"}}),
                };
                writeln!(stdin, "{reply}")?;
                stdin.flush()?;
            }
        }
    }

    /// Sends one message to a web server, and returns the messages in its answer.
    fn post(&mut self, message: &Value, modern: bool, limit: Duration) -> Result<Vec<Value>> {
        let Self::Web { url, key, session } = self else {
            bail!("not a web server");
        };
        let version = if modern { VERSION } else { HANDSHAKE_VERSION };
        let method = message["method"].as_str().unwrap_or("");
        let mut request = http(limit)
            .post(url.as_str())
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", version);
        if modern {
            request = request.header("Mcp-Method", method);
            if let Some(name) = message["params"]["name"].as_str() {
                request = request.header("Mcp-Name", name);
            }
        }
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session.as_str());
        }
        let mut reply = request.send_json(message).context("cannot connect")?;
        let status = reply.status().as_u16();
        let header = |name: &str| {
            let value = reply.headers().get(name)?.to_str().ok()?;
            Some(value.to_string())
        };
        if let Some(new) = header("mcp-session-id") {
            *session = Some(new);
        }
        let stream = header("content-type").is_some_and(|t| t.starts_with("text/event-stream"));
        let text = reply
            .body_mut()
            .with_config()
            .limit(50_000_000)
            .read_to_string()?;
        let messages: Vec<Value> = if stream {
            let data = text.lines().filter_map(|l| l.strip_prefix("data:"));
            data.filter_map(|d| serde_json::from_str(d.trim()).ok())
                .collect()
        } else {
            serde_json::from_str(&text).into_iter().collect()
        };
        let refused = messages.iter().any(|m| m["error"].is_object());
        if !(200..300).contains(&status) && !refused {
            if status == 400 && method == "initialize" {
                bail!(Refused("no handshake".into()));
            }
            bail!("{}", crate::backend::explain(status, &text));
        }
        Ok(messages)
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        if let Self::Program { child, .. } = self
            && matches!(child.try_wait(), Ok(None))
        {
            kill_tree(child);
        }
    }
}

/// Splits what a user typed into a program and its arguments. Quotes keep spaces.
pub fn split(line: &str) -> Vec<String> {
    let (mut parts, mut part, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    parts.push(std::mem::take(&mut part));
                    any = false;
                }
            }
            c => {
                part.push(c);
                any = true;
            }
        }
    }
    if any {
        parts.push(part);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_commands() {
        assert_eq!(
            split(r#"npx -y "my server"  D:\x"#),
            ["npx", "-y", "my server", r"D:\x"]
        );
        assert!(split("  ").is_empty());
    }

    #[test]
    fn makes_safe_names() {
        let server = Server {
            name: "My files!".into(),
            ..Server::default()
        };
        let tool = describe(0, &server, &json!({"name": "read.all"})).unwrap();
        assert_eq!(tool.public, "mcp__My_files___read_all");
        assert_eq!(tool.definition["function"]["parameters"]["type"], "object");
    }
}
