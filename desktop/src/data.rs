//! The files shared with the MaaX CLI, in `~/.maax`.

use crate::link;
use serde::Deserialize;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

pub type Result<T, E = Box<dyn Error + Send + Sync>> = std::result::Result<T, E>;

pub const TOOLS: [(&str, &str); 14] = [
    ("read_file", "Read files"),
    ("list_dir", "List folders"),
    ("view_image", "Look at images"),
    ("view_video", "Look at videos"),
    ("write_file", "Create files"),
    ("edit_file", "Edit files"),
    ("document", "Work with documents"),
    ("run_command", "Run commands"),
    ("run_pipeline", "Run video pipelines"),
    ("run_agent", "Use helpers"),
    ("web", "Read websites"),
    ("browser", "Use the browser"),
    ("computer", "Use the computer"),
    ("mcp", "Use MCP tools"),
];

#[derive(Clone)]
pub struct Paths {
    pub home: PathBuf,
    /// The `maax` program.
    pub maax: PathBuf,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Api {
    pub name: String,
    pub url: String,
    pub model: String,
    /// The name its key is saved under.
    pub key_name: String,
    pub paused: bool,
}

#[derive(Clone, Default)]
pub struct Agent {
    pub name: String,
    pub instructions: String,
    pub folder: String,
    /// Empty: any active API.
    pub api: String,
    pub tools: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub agent: Option<String>,
    pub folder: PathBuf,
    /// A chat that can only talk, without a folder or tools.
    #[serde(default)]
    pub plain: bool,
    pub updated: u64,
}

/// An AI service that needs only a key.
#[derive(Clone, Deserialize)]
pub struct Service {
    pub id: String,
    pub name: String,
    pub about: String,
    pub key_page: String,
    pub base_url: String,
    pub connected: bool,
}

#[derive(Clone, Deserialize)]
pub struct Model {
    pub id: String,
    pub price: String,
    pub context: Option<u64>,
    pub tools: bool,
    pub images: bool,
}

impl Model {
    /// What the search looks through, and what is shown beside the name.
    pub fn facts(&self) -> Vec<String> {
        let mut facts = vec![self.price.clone()];
        facts.extend(self.context.map(|size| match size {
            0..1_000_000 => format!("{}k context", size / 1000),
            _ => format!("{}M context", size / 1_000_000),
        }));
        facts.extend(self.images.then(|| "images".into()));
        facts.extend(self.tools.then(|| "tools".into()));
        facts
    }
}

/// How the app looks: `desktop.toml`.
#[derive(Clone, PartialEq)]
pub struct Look {
    pub theme: String,
    pub size: f32,
    pub font: Option<PathBuf>,
    /// The folder of the Documents page.
    pub documents: Option<PathBuf>,
    /// Start the Telegram bot together with the app.
    pub telegram: bool,
    /// The sidebar is folded to a narrow strip.
    pub folded: bool,
}

/// An MCP server in the settings: its name, and its command or address.
pub type Server = (String, String);

impl Paths {
    pub fn find() -> Result<Self> {
        let user = std::env::home_dir().ok_or("cannot find your home folder")?;
        let home = std::env::var_os("MAAX_HOME").map_or(user.join(".maax"), PathBuf::from);
        let file = format!("maax{}", std::env::consts::EXE_SUFFIX);
        let beside = std::env::current_exe()?.with_file_name(&file);
        let installed = user.join(".cargo").join("bin").join(&file);
        let maax = [beside, installed].into_iter().find(|p| p.is_file());
        // Otherwise the system looks for it on the PATH.
        Ok(Self {
            home,
            maax: maax.unwrap_or(file.into()),
        })
    }

    /// Where chats without a project work and put new files.
    pub fn workspace(&self) -> Result<PathBuf> {
        let folder = self.home.join("workspace");
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.maax);
        command.env("MAAX_HOME", &self.home);
        link::hide_window(&mut command);
        command
    }

    /// Runs a short `maax` command and returns what it printed.
    pub fn maax(&self, args: &[&str], input: &str) -> Result<String> {
        use std::io::Write;
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start the MaaX CLI ({e}). Is it installed?"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    // --- APIs ---

    fn config(&self) -> Result<DocumentMut> {
        let path = self.home.join("config.toml");
        if !path.exists() {
            self.maax(&["init"], "")?;
        }
        Ok(std::fs::read_to_string(&path)?.parse()?)
    }

    pub fn apis(&self) -> Result<Vec<Api>> {
        let config = self.config()?;
        let text =
            |t: &Table, key: &str| t.get(key).and_then(Item::as_str).unwrap_or("").to_string();
        let tables = config.get("backend").and_then(Item::as_array_of_tables);
        Ok(tables
            .into_iter()
            .flatten()
            .map(|t| Api {
                name: text(t, "name"),
                url: text(t, "base_url"),
                model: text(t, "model"),
                key_name: text(t, "api_key_env"),
                paused: t.get("paused").and_then(Item::as_bool).unwrap_or(false),
            })
            .collect())
    }

    fn change_apis(&self, change: impl FnOnce(&mut ArrayOfTables) -> Result<()>) -> Result<()> {
        let mut config = self.config()?;
        let list = config
            .entry("backend")
            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .ok_or("the config has an unexpected layout")?;
        change(list)?;
        write(&self.home.join("config.toml"), &config.to_string())
    }

    /// Adds an API, or changes the one named `old`. Other settings stay as they are.
    pub fn save_api(&self, api: &Api, old: Option<&str>) -> Result<()> {
        // Leave out anything copied along with the URL.
        let url = api.url.split_whitespace().next().unwrap_or("").to_string();
        let api = &Api { url, ..api.clone() };
        for (what, text) in [
            ("name", &api.name),
            ("URL", &api.url),
            ("model", &api.model),
        ] {
            if text.trim().is_empty() {
                return Err(format!("Enter a {what}.").into());
            }
        }
        if api.model.contains("://") {
            return Err(
                "The model is a web address. Enter the model's name, or use Show models.".into(),
            );
        }
        if !api.url.starts_with("https://") && !api.url.starts_with("http://") {
            return Err("The URL must start with https:// or http://".into());
        }
        if self
            .apis()?
            .iter()
            .any(|a| a.name == api.name && Some(a.name.as_str()) != old)
        {
            return Err(format!("There is already an API named '{}'.", api.name).into());
        }
        self.change_apis(|list| {
            if old.is_none() {
                list.push(Table::new());
            }
            let table = match old {
                Some(old) => find(list, old)?,
                None => list.iter_mut().last().ok_or("cannot add the API")?,
            };
            table["name"] = value(api.name.trim());
            table["base_url"] = value(api.url.trim());
            table["model"] = value(api.model.trim());
            if api.key_name.trim().is_empty() {
                table.remove("api_key_env");
            } else {
                table["api_key_env"] = value(api.key_name.trim());
            }
            Ok(())
        })
    }

    pub fn pause_api(&self, name: &str, paused: bool) -> Result<()> {
        self.change_apis(|list| {
            find(list, name)?["paused"] = value(paused);
            Ok(())
        })
    }

    /// Makes an API the first to be tried.
    pub fn prefer_api(&self, name: &str) -> Result<()> {
        self.change_apis(|list| {
            let mut tables: Vec<Table> = list.iter().cloned().collect();
            let at = tables
                .iter()
                .position(|t| named(t, name))
                .ok_or("there is no such API")?;
            tables[..=at].rotate_right(1);
            // Move the contents, not the tables: those remember their place in the file.
            for (slot, table) in list.iter_mut().zip(tables) {
                slot.clear();
                slot.extend(table);
            }
            Ok(())
        })
    }

    pub fn delete_api(&self, name: &str) -> Result<()> {
        let apis = self.apis()?;
        if apis.len() < 2 {
            return Err("Keep at least one API. Add another before deleting this one.".into());
        }
        self.change_apis(|list| {
            let at = list
                .iter()
                .position(|t| named(t, name))
                .ok_or("there is no such API")?;
            list.remove(at);
            Ok(())
        })?;
        let key = apis
            .iter()
            .find(|a| a.name == name)
            .map_or("", |a| &a.key_name);
        let shared = apis.iter().any(|a| a.name != name && a.key_name == key);
        if !key.is_empty() && !shared {
            self.maax(&["key", "delete", key], "")?;
        }
        Ok(())
    }

    /// The models an API offers. Uses the saved key when `key` is empty.
    pub fn models(&self, api: &Api, key: &str) -> Result<Vec<String>> {
        let url = api.url.split_whitespace().next().unwrap_or("");
        let mut args = vec!["models", "--url", url];
        if !api.key_name.is_empty() {
            args.extend(["--key-name", &api.key_name]);
        }
        let list = self.maax(&args, &format!("{}\n", key.trim()))?;
        Ok(list.lines().map(String::from).collect())
    }

    // --- Services ---

    pub fn services(&self) -> Result<Vec<Service>> {
        Ok(serde_json::from_str(&self.maax(&["connectors"], "")?)?)
    }

    pub fn service_models(&self, id: &str) -> Result<Vec<Model>> {
        Ok(serde_json::from_str(
            &self.maax(&["models", "--service", id], "")?,
        )?)
    }

    /// Saves a key and sets up a model. Returns the model's name.
    pub fn connect(&self, id: &str, key: &str) -> Result<String> {
        self.maax(&["connect", id], &format!("{}\n", key.trim()))
    }

    pub fn disconnect(&self, id: &str) -> Result<()> {
        self.maax(&["disconnect", id], "").map(drop)
    }

    pub fn use_model(&self, id: &str, model: &str) -> Result<String> {
        self.maax(&["use", id, model], "")
    }

    // --- Extra tools ---

    pub fn switched_on(&self, name: &str) -> bool {
        let config = self.config().ok();
        config.and_then(|c| c.get(name)?.as_bool()).unwrap_or(false)
    }

    pub fn switch(&self, name: &str, on: bool) -> Result<()> {
        self.maax(&["switch", name, if on { "true" } else { "false" }], "")
            .map(drop)
    }

    pub fn servers(&self) -> Vec<Server> {
        let Ok(config) = self.config() else {
            return Vec::new();
        };
        let list = config.get("mcp").and_then(Item::as_array_of_tables);
        let list = list.into_iter().flatten();
        list.map(|t| {
            let name = t
                .get("name")
                .and_then(Item::as_str)
                .unwrap_or("")
                .to_string();
            let url = t.get("url").and_then(Item::as_str).map(String::from);
            let words = t.get("command").and_then(Item::as_array);
            let words = words.into_iter().flatten().filter_map(|w| w.as_str());
            (
                name,
                url.unwrap_or_else(|| words.collect::<Vec<_>>().join(" ")),
            )
        })
        .collect()
    }

    pub fn add_server(&self, name: &str, what: &str) -> Result<()> {
        let mut args = vec!["mcp", "add", name.trim()];
        args.extend(what.split_whitespace());
        if args.len() < 4 || name.trim().is_empty() {
            return Err("Enter a name, and a command or an https:// address.".into());
        }
        self.maax(&args, "").map(drop)
    }

    pub fn remove_server(&self, name: &str) -> Result<()> {
        self.maax(&["mcp", "remove", name], "").map(drop)
    }

    // --- Agents ---

    pub fn agents(&self) -> Vec<String> {
        let mut names: Vec<String> = files(&self.home.join("agents"), "toml")
            .iter()
            .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
            .collect();
        names.sort();
        names
    }

    pub fn create_agent(&self, agent: &Agent) -> Result<()> {
        let name = agent.name.trim();
        let safe = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ');
        if name.is_empty() || !name.chars().all(safe) {
            return Err("Enter a name using letters, digits, spaces, - and _.".into());
        }
        if !Path::new(&agent.folder).is_dir() {
            return Err("Choose a folder that exists.".into());
        }
        let path = self.home.join("agents").join(format!("{name}.toml"));
        if path.exists() {
            return Err(format!("There is already an agent named '{name}'.").into());
        }
        let mut file = DocumentMut::new();
        file["instructions"] = value(agent.instructions.trim());
        file["folder"] = value(&agent.folder);
        if !agent.api.is_empty() {
            file["backend"] = value(&agent.api);
        }
        file["tools"] = value(agent.tools.iter().map(String::as_str).collect::<Array>());
        write(&path, &file.to_string())
    }

    pub fn delete_agent(&self, name: &str) -> Result<()> {
        Ok(std::fs::remove_file(
            self.home.join("agents").join(format!("{name}.toml")),
        )?)
    }

    // --- History ---

    /// Newest first. Files that cannot be read are left out.
    pub fn sessions(&self) -> Vec<Session> {
        let mut list: Vec<Session> = files(&self.home.join("sessions"), "json")
            .iter()
            .filter_map(|p| serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok())
            .collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.updated));
        list
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        // Only a listed session can be deleted, so an id cannot point elsewhere.
        let path = files(&self.home.join("sessions"), "json")
            .into_iter()
            .find(|p| p.file_stem().is_some_and(|s| s == id))
            .ok_or("the session is already gone")?;
        Ok(std::fs::remove_file(path)?)
    }

    // --- App settings ---

    pub fn look(&self) -> Look {
        let text = std::fs::read_to_string(self.home.join("desktop.toml")).unwrap_or_default();
        let file: DocumentMut = text.parse().unwrap_or_default();
        let word = |key: &str| file.get(key).and_then(Item::as_str).map(String::from);
        let on = |key: &str| file.get(key).and_then(Item::as_bool).unwrap_or(false);
        let size = file.get("size").and_then(Item::as_float).unwrap_or(15.0);
        Look {
            theme: word("theme").unwrap_or("System".into()),
            size: size.clamp(12.0, 22.0) as f32,
            font: word("font").map(PathBuf::from),
            documents: word("documents").map(PathBuf::from),
            telegram: on("telegram"),
            folded: on("folded"),
        }
    }

    pub fn save_look(&self, look: &Look) -> Result<()> {
        let mut file = DocumentMut::new();
        file["theme"] = value(&look.theme);
        file["size"] = value(f64::from(look.size));
        if let Some(font) = &look.font {
            file["font"] = value(font.display().to_string());
        }
        if let Some(folder) = &look.documents {
            file["documents"] = value(folder.display().to_string());
        }
        if look.telegram {
            file["telegram"] = value(true);
        }
        if look.folded {
            file["folded"] = value(true);
        }
        write(&self.home.join("desktop.toml"), &file.to_string())
    }
}

fn named(table: &Table, name: &str) -> bool {
    table.get("name").and_then(Item::as_str) == Some(name)
}

fn find<'a>(list: &'a mut ArrayOfTables, name: &str) -> Result<&'a mut Table> {
    let found = list.iter_mut().find(|t| named(t, name));
    Ok(found.ok_or("there is no such API")?)
}

fn files(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let paths = entries.map(|e| e.path());
    paths
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .collect()
}

fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text)?;
    Ok(std::fs::rename(&temp, path)?)
}
