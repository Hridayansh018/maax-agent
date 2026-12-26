//! User configuration. It is only read from the user's home folder or an
//! explicit `--config` path, never from the current project: a config can start
//! programs and decides where API keys are sent.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG: &str = include_str!("../examples/config.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(rename = "backend")]
    pub backends: Vec<Backend>,
    /// Most model calls allowed while answering one message.
    #[serde(default = "default_max_steps")]
    pub max_steps: usize,
    /// Let the agent use MaaX's own browser. Each site asks first.
    #[serde(default)]
    pub browser_use: bool,
    /// Show that browser as a window. The app shows it on its Browser page instead.
    #[serde(default)]
    pub browser_window: bool,
    /// Let Playwright drive the browser, for longer automations. Needs Node.js.
    #[serde(default)]
    pub playwright: bool,
    /// Let the agent see the screen and use the mouse and keyboard.
    #[serde(default)]
    pub computer_use: bool,
    /// Who may use the Telegram bot.
    pub telegram: Option<Telegram>,
    /// Model Context Protocol servers.
    #[serde(default, rename = "mcp")]
    pub servers: Vec<crate::mcp::Server>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Telegram {
    /// The number of the only account it answers.
    pub owner: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub name: String,
    /// OpenAI-compatible base URL, for example `https://openrouter.ai/api/v1`.
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable that holds the key (never the key itself).
    pub api_key_env: Option<String>,
    /// Checked before use when `start` is set. Defaults to `<base_url>/models`.
    pub health_url: Option<String>,
    /// Program and arguments that bring the backend up when it is not live.
    pub start: Option<Vec<String>>,
    #[serde(default = "default_start_timeout")]
    pub start_timeout_secs: u64,
    #[serde(default = "default_request_timeout")]
    pub request_timeout_secs: u64,
    /// Whether the API needs Gemini thought signatures. Detected from the URL.
    pub thought_signatures: Option<bool>,
    /// Skipped until it is active again.
    #[serde(default)]
    pub paused: bool,
    /// How many tokens the model can hold, to show how full a chat is.
    pub context: Option<u64>,
    /// The longest answer to ask for. Some services need this.
    pub max_tokens: Option<u64>,
}

fn default_max_steps() -> usize {
    40
}
fn default_start_timeout() -> u64 {
    900
}
fn default_request_timeout() -> u64 {
    300
}

impl Backend {
    pub fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    /// The key from the environment or else the system's credential store, or an
    /// error naming the variable that must be set.
    pub fn api_key(&self) -> Result<Option<String>> {
        let Some(var) = &self.api_key_env else {
            return Ok(None);
        };
        match std::env::var(var) {
            Ok(key) if !key.trim().is_empty() => Ok(Some(key.trim().to_string())),
            _ => match crate::keys::get(var) {
                Some(key) => Ok(Some(key)),
                None => bail!("{var} is not set"),
            },
        }
    }

    pub fn needs_signatures(&self) -> bool {
        self.thought_signatures
            .unwrap_or_else(|| self.base_url.contains("generativelanguage.googleapis.com"))
    }
}

impl Config {
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        let text = match explicit {
            Some(path) => std::fs::read_to_string(path)
                .with_context(|| format!("cannot read config {}", path.display()))?,
            None => match std::fs::read_to_string(default_path()?) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => DEFAULT_CONFIG.to_string(),
                Err(e) => return Err(e).context("cannot read the MaaX config"),
            },
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).context("invalid config")?;
        if config.backends.is_empty() {
            bail!("the config needs at least one [[backend]]");
        }
        for backend in &config.backends {
            if backend.start.as_ref().is_some_and(|s| s.is_empty()) {
                bail!("backend '{}': start must name a program", backend.name);
            }
        }
        Ok(config)
    }

    /// Variables holding keys, which are hidden from the commands MaaX runs.
    pub fn secret_vars(&self) -> Vec<String> {
        self.backends
            .iter()
            .filter_map(|b| b.api_key_env.clone())
            .chain([crate::telegram::KEY.to_string()])
            .collect()
    }
}

/// Changes the settings file and keeps everything else in it, comments included.
pub fn edit(
    file: Option<&Path>,
    change: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
) -> Result<()> {
    let path = match file {
        Some(file) => file.to_path_buf(),
        None => default_path()?,
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DEFAULT_CONFIG.to_string(),
        Err(e) => return Err(e).context("cannot read the settings"),
    };
    let mut settings = text.parse().context("the settings are damaged")?;
    change(&mut settings)?;
    let text = settings.to_string();
    Config::parse(&text)?;
    if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder)?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &path).context("cannot save the settings")
}

const SWITCHES: [&str; 4] = [
    "browser_use",
    "computer_use",
    "browser_window",
    "playwright",
];

/// Turns something that is on or off to the other.
pub fn switch(file: Option<&Path>, name: &str, on: bool) -> Result<()> {
    if !SWITCHES.contains(&name) {
        bail!("these can be switched: {}", SWITCHES.join(", "));
    }
    edit(file, |settings| {
        settings[name] = toml_edit::value(on);
        Ok(())
    })
}

/// Adds an MCP server: a web address, or a program and its arguments.
pub fn add_server(file: Option<&Path>, name: &str, parts: &[String]) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || parts.is_empty() {
        bail!("give a name, and then a command or an https:// address");
    }
    edit(file, |settings| {
        let mut server = toml_edit::Table::new();
        server["name"] = toml_edit::value(name);
        if parts[0].starts_with("http://") || parts[0].starts_with("https://") {
            server["url"] = toml_edit::value(&parts[0]);
        } else {
            let list: toml_edit::Array = parts.iter().map(String::as_str).collect();
            server["command"] = toml_edit::value(list);
        }
        let list = settings
            .entry("mcp")
            .or_insert(toml_edit::Item::ArrayOfTables(Default::default()))
            .as_array_of_tables_mut()
            .context("the settings have an unexpected layout")?;
        if list
            .iter()
            .any(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
        {
            bail!("there is already an MCP server named '{name}'");
        }
        list.push(server);
        Ok(())
    })
}

pub fn remove_server(file: Option<&Path>, name: &str) -> Result<()> {
    edit(file, |settings| {
        let list = settings
            .get_mut("mcp")
            .and_then(|m| m.as_array_of_tables_mut());
        let list = list.context("there are no MCP servers")?;
        let hit = |t: &toml_edit::Table| t.get("name").and_then(|n| n.as_str()) == Some(name);
        let at = list.iter().position(hit);
        list.remove(at.with_context(|| format!("there is no MCP server named '{name}'"))?);
        Ok(())
    })
}

pub fn default_path() -> Result<PathBuf> {
    Ok(home()?.join("config.toml"))
}

/// The folder for settings, agents and history: `~/.maax`, or `MAAX_HOME`.
pub fn home() -> Result<PathBuf> {
    if let Some(folder) = std::env::var_os("MAAX_HOME").filter(|f| !f.is_empty()) {
        return Ok(folder.into());
    }
    let home = std::env::home_dir().context("cannot find your home folder")?;
    Ok(home.join(".maax"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let config = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(config.backends[0].model, "gemini-helium");
        assert!(config.backends[0].needs_signatures());
        assert!(!config.backends[1].needs_signatures());
    }

    #[test]
    fn rejects_unknown_fields_and_empty_start() {
        let base = "[[backend]]\nname='a'\nbase_url='http://x'\nmodel='m'\n";
        assert!(Config::parse(base).is_ok());
        assert!(Config::parse(&format!("{base}api_key='oops'\n")).is_err());
        assert!(Config::parse(&format!("{base}start=[]\n")).is_err());
    }
}
