//! Saved conversations and agent profiles, in the MaaX home folder.

use crate::config;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// One conversation. It holds everything the agent read, so it stays on this PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    /// The first message, shortened.
    pub title: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub folder: PathBuf,
    /// A chat without tools. It must stay that way when it is continued.
    #[serde(default)]
    pub plain: bool,
    /// Seconds since 1970.
    pub updated: u64,
    pub messages: Vec<Value>,
}

/// An agent the user set up: `agents/<name>.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub instructions: String,
    /// Where it works, unless a folder is given when it starts.
    pub folder: Option<PathBuf>,
    /// Use only this backend.
    pub backend: Option<String>,
    /// The tools it may use. All of them when left out.
    pub tools: Option<Vec<String>>,
}

/// Names become file names, so anything that could leave the folder is refused.
fn check(name: &str) -> Result<()> {
    let safe = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ');
    if name.trim().is_empty() || name.trim() != name || !name.chars().all(safe) {
        bail!("'{name}' may only contain letters, digits, spaces, - and _");
    }
    Ok(())
}

/// What the terminal interface remembers: `cli.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Choices {
    /// The backend picked with /model. All active ones in order when left out.
    pub backend: Option<String>,
    /// Context sizes given with /context, by backend.
    #[serde(default)]
    pub contexts: BTreeMap<String, u64>,
}

impl Choices {
    pub fn load() -> Self {
        let read = || -> Result<Self> {
            let text = std::fs::read_to_string(config::home()?.join("cli.toml"))?;
            Ok(toml::from_str(&text)?)
        };
        read().unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let folder = config::home()?;
        std::fs::create_dir_all(&folder)?;
        Ok(std::fs::write(
            folder.join("cli.toml"),
            toml::to_string(self)?,
        )?)
    }
}

impl Profile {
    /// The names of the agents that are set up.
    pub fn names() -> Vec<String> {
        let folder = config::home().map(|h| h.join("agents"));
        let files = folder.and_then(|f| Ok(std::fs::read_dir(f)?));
        let mut names: Vec<String> = files
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(".toml")?.to_string()))
            .collect();
        names.sort();
        names
    }

    pub fn load(name: &str) -> Result<Self> {
        check(name)?;
        let path = config::home()?.join("agents").join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("there is no agent named '{name}'"))?;
        toml::from_str(&text).with_context(|| format!("invalid agent {}", path.display()))
    }
}

impl Session {
    pub fn new(agent: Option<String>, folder: PathBuf) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            id: format!("{:x}-{:x}", now.as_micros(), std::process::id()),
            title: String::new(),
            agent,
            folder,
            plain: false,
            updated: now.as_secs(),
            messages: Vec::new(),
        }
    }

    /// Every saved session, newest first. Files that cannot be read are left out.
    pub fn list() -> Vec<Self> {
        let folder = config::home().map(|h| h.join("sessions"));
        let files = folder.and_then(|f| Ok(std::fs::read_dir(f)?));
        let mut list: Vec<Self> = files
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
            .filter_map(|f| serde_json::from_str(&std::fs::read_to_string(f.path()).ok()?).ok())
            .collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.updated));
        list
    }

    fn path(id: &str) -> Result<PathBuf> {
        check(id)?;
        Ok(config::home()?.join("sessions").join(format!("{id}.json")))
    }

    pub fn load(id: &str) -> Result<Self> {
        let text = std::fs::read_to_string(Self::path(id)?)
            .with_context(|| format!("there is no session '{id}'"))?;
        serde_json::from_str(&text).with_context(|| format!("session '{id}' is damaged"))
    }

    pub fn save(&mut self, messages: &[Value]) -> Result<()> {
        self.messages = messages.to_vec();
        if self.title.is_empty() {
            let first = messages.iter().find(|m| m["role"] == "user");
            let text = first.map(crate::media::text_of).unwrap_or_default();
            let text = crate::attach::shown(&text);
            self.title = text.split_whitespace().collect::<Vec<_>>().join(" ");
            self.title = self.title.chars().take(80).collect();
        }
        self.updated = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let path = Self::path(&self.id)?;
        let folder = path.parent().context("no session folder")?;
        std::fs::create_dir_all(folder)?;
        #[cfg(unix)]
        std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_string(self)?)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_folder() {
        for good in ["Video writer", "a-1_b", "видео"] {
            assert!(check(good).is_ok(), "{good}");
        }
        for bad in ["", " x", "../x", "a/b", "a\\b", "C:x", "x.toml"] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }
}
