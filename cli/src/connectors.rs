//! AI services that need nothing but a key: MaaX knows their address, finds their
//! models and sets one up.

use crate::backend::{explain, http, with_key};
use crate::config::{self, Backend, Config};
use crate::keys;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use toml_edit::{ArrayOfTables, Item, Table, value};

pub struct Connector {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Where to make a key.
    pub key_page: &'static str,
    pub key_name: &'static str,
    pub base_url: &'static str,
    pricing: Pricing,
    /// Good models to begin with. The first one on offer is used.
    defaults: &'static [&'static str],
    /// For services that refuse requests without a limit.
    max_tokens: Option<i64>,
}

/// How to tell what a model costs.
enum Pricing {
    /// The service says so itself.
    Reported,
    /// Every model can be used for free, up to a limit.
    FreePlan,
    /// Beginnings of names that are free up to a limit, and that are paid.
    Known(&'static [&'static str], &'static [&'static str]),
    Paid,
}

pub const ALL: [Connector; 11] = [
    Connector {
        id: "gemini",
        name: "Gemini",
        about: "Google. Free with limits, sees images",
        key_page: "https://aistudio.google.com/apikey",
        key_name: "GEMINI_API_KEY",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        // From https://aistudio.google.com/docs/pricing in December 2026.
        pricing: Pricing::Known(
            &[
                "gemini-helium",
                "gemini-hydrogen",
                "gemini-3.8-flash",
                "gemini-3.6-flash",
                "gemini-3.5-flash-lite",
                "gemini-3.1-flash-lite",
                "gemini-3-flash",
                "gemini-2.5-flash-lite",
                "gemma-4",
            ],
            &["gemini-carbon", "gemini-neon"],
        ),
        defaults: &["gemini-helium", "gemini-3.8-flash"],
        max_tokens: None,
    },
    Connector {
        id: "openrouter",
        name: "OpenRouter",
        about: "Hundreds of models from many companies, some free",
        key_page: "https://openrouter.ai/keys",
        key_name: "OPENROUTER_API_KEY",
        base_url: "https://openrouter.ai/api/v1",
        pricing: Pricing::Reported,
        defaults: &["openrouter/free"],
        max_tokens: None,
    },
    Connector {
        id: "groq",
        name: "Groq",
        about: "Very fast open models. Free with limits",
        key_page: "https://console.groq.com/keys",
        key_name: "GROQ_API_KEY",
        base_url: "https://api.groq.com/openai/v1",
        pricing: Pricing::FreePlan,
        defaults: &["qwen/qwen3.8-27b", "openai/gpt-oss-120b"],
        max_tokens: None,
    },
    Connector {
        id: "nvidia",
        name: "NVIDIA",
        about: "Many large open models. Free for testing",
        key_page: "https://build.nvidia.com",
        key_name: "NVIDIA_API_KEY",
        base_url: "https://integrate.api.nvidia.com/v1",
        pricing: Pricing::FreePlan,
        defaults: &["z-ai/glm-5.3", "openai/gpt-oss-120b"],
        max_tokens: None,
    },
    Connector {
        id: "openai",
        name: "OpenAI",
        about: "GPT models. Paid",
        key_page: "https://platform.openai.com/api-keys",
        key_name: "OPENAI_API_KEY",
        base_url: "https://api.openai.com/v1",
        pricing: Pricing::Paid,
        defaults: &[],
        max_tokens: None,
    },
    Connector {
        id: "anthropic",
        name: "Anthropic",
        about: "Claude models. Paid",
        key_page: "https://platform.claude.com/settings/keys",
        key_name: "ANTHROPIC_API_KEY",
        base_url: "https://api.anthropic.com/v1",
        pricing: Pricing::Paid,
        defaults: &["claude-sonnet-5-6", "claude-haiku-5-5"],
        max_tokens: None,
    },
    Connector {
        id: "deepseek",
        name: "DeepSeek",
        about: "Low-cost models. Paid",
        key_page: "https://platform.deepseek.com/api_keys",
        key_name: "DEEPSEEK_API_KEY",
        base_url: "https://api.deepseek.com/v1",
        pricing: Pricing::Paid,
        defaults: &[],
        max_tokens: None,
    },
    Connector {
        id: "mistral",
        name: "Mistral",
        about: "European models",
        key_page: "https://console.mistral.ai/api-keys",
        key_name: "MISTRAL_API_KEY",
        base_url: "https://api.mistral.ai/v1",
        pricing: Pricing::Known(&[], &[]),
        defaults: &["mistral-large-latest"],
        max_tokens: None,
    },
    Connector {
        id: "xai",
        name: "xAI",
        about: "Grok models. Paid",
        key_page: "https://console.x.ai",
        key_name: "XAI_API_KEY",
        base_url: "https://api.x.ai/v1",
        pricing: Pricing::Paid,
        defaults: &[],
        max_tokens: None,
    },
    Connector {
        id: "cerebras",
        name: "Cerebras",
        about: "Very fast open models. Paid, with a short trial",
        key_page: "https://cloud.cerebras.ai",
        key_name: "CEREBRAS_API_KEY",
        base_url: "https://api.cerebras.ai/v1",
        pricing: Pricing::Paid,
        defaults: &["gpt-oss-120b"],
        max_tokens: None,
    },
    Connector {
        id: "arena",
        name: "Arena",
        about: "Models of many companies with one balance. Paid",
        key_page: "https://platform.arena.ai",
        key_name: "ARENA_API_KEY",
        base_url: "https://api.arena.ai/v1",
        pricing: Pricing::Paid,
        defaults: &["arena-auto"],
        max_tokens: Some(8192),
    },
];

/// Parts of names of models that cannot chat.
const OTHER_KINDS: [&str; 22] = [
    "embed",
    "whisper",
    "tts",
    "audio",
    "speech",
    "transcri",
    "moderation",
    "guard",
    "rerank",
    "realtime",
    "-live",
    "dall-e",
    "sora",
    "imagen",
    "veo",
    "lyria",
    "orpheus",
    "-image",
    "ocr",
    "gliner",
    "reward",
    "translate",
];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Model {
    pub id: String,
    /// "free", "free with limits", "paid" or "price not listed".
    pub price: String,
    pub context: Option<u64>,
    pub tools: bool,
    pub images: bool,
}

impl Model {
    /// The facts that can be searched, such as "free, 262k, images".
    pub fn facts(&self) -> String {
        let mut facts = vec![self.price.clone()];
        if let Some(size) = self.context {
            facts.push(match size {
                0..1_000_000 => format!("{}k", size / 1000),
                _ => format!("{}M", size / 1_000_000),
            });
        }
        if self.images {
            facts.push("images".into());
        }
        if self.tools {
            facts.push("tools".into());
        }
        facts.join(", ")
    }
}

pub fn find(name: &str) -> Result<&'static Connector> {
    let wanted = name.trim().to_lowercase();
    let hit = |c: &&Connector| c.id == wanted || c.name.to_lowercase() == wanted;
    ALL.iter().find(hit).with_context(|| {
        let names: Vec<_> = ALL.iter().map(|c| c.id).collect();
        format!(
            "there is no connector '{name}'. Choose one of: {}",
            names.join(", ")
        )
    })
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

impl Connector {
    fn mine(&self, backend: &Backend) -> bool {
        same_address(&backend.base_url, self.base_url)
    }

    /// The saved key and its name. A model that was set up by hand counts too.
    pub fn key(&self, config: &Config) -> Option<(String, String)> {
        let own = [self.key_name.to_string()];
        let others = config.backends.iter().filter(|b| self.mine(b));
        let names = own
            .into_iter()
            .chain(others.filter_map(|b| b.api_key_env.clone()));
        names.into_iter().find_map(|name| {
            let given = std::env::var(&name).ok().filter(|k| !k.trim().is_empty());
            Some((name.clone(), given.or_else(|| keys::get(&name))?))
        })
    }

    fn price(&self, id: &str, model: &Value) -> &'static str {
        match self.pricing {
            Pricing::FreePlan => "free with limits",
            Pricing::Paid => "paid",
            Pricing::Reported => {
                let zero = |key: &str| {
                    let price = model["pricing"][key].as_str();
                    price.and_then(|p| p.parse::<f64>().ok()).map(|p| p == 0.0)
                };
                match (zero("prompt"), zero("completion")) {
                    (Some(true), Some(true)) => "free",
                    (Some(_), Some(_)) => "paid",
                    _ => "price not listed",
                }
            }
            Pricing::Known(free, paid) => {
                let begins = |list: &[&str]| list.iter().any(|p| id.starts_with(p));
                if begins(free) {
                    "free with limits"
                } else if begins(paid) {
                    "paid"
                } else {
                    "price not listed"
                }
            }
        }
    }

    /// Reads a service's list, leaving out models that cannot chat.
    fn read(&self, list: &Value) -> Result<Vec<Model>> {
        let list = list["data"]
            .as_array()
            .context("the service sent no list of models")?;
        let mut models: Vec<Model> = list
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?;
                let id = id.strip_prefix("models/").unwrap_or(id);
                let has = |v: &Value, word: &str| {
                    v.as_array().is_some_and(|a| a.iter().any(|x| x == word))
                };
                let kinds = &m["architecture"];
                let outputs = &kinds["output_modalities"];
                let writes = !outputs.is_array() || has(outputs, "text");
                let chats = writes && !OTHER_KINDS.iter().any(|k| id.to_lowercase().contains(k));
                let known = self.id != "gemini" || id.starts_with("gem");
                (chats && known).then(|| Model {
                    id: id.to_string(),
                    price: self.price(id, m).to_string(),
                    context: m["context_length"]
                        .as_u64()
                        .or(m["context_window"].as_u64()),
                    tools: has(&m["supported_parameters"], "tools"),
                    images: has(&kinds["input_modalities"], "image"),
                })
            })
            .collect();
        models.sort_by_key(|m| (!m.price.starts_with("free"), m.id.clone()));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }

    pub fn models(&self, key: &str) -> Result<Vec<Model>> {
        let url = format!("{}/models", self.base_url);
        let request = http(Duration::from_secs(30)).get(&url);
        let mut reply = with_key(request, &url, Some(key))
            .call()
            .context("cannot connect")?;
        let status = reply.status().as_u16();
        let text = reply
            .body_mut()
            .with_config()
            .limit(30_000_000)
            .read_to_string()?;
        if !(200..300).contains(&status) {
            bail!("{}", explain(status, &text));
        }
        self.read(&serde_json::from_str(&text).context("the service sent no list of models")?)
    }

    /// Some lists are public, so only a real request shows that a key works.
    fn test(&self, key: &str, model: &str) -> Result<()> {
        let url = format!("{}/chat/completions", self.base_url);
        let request = http(Duration::from_secs(45)).post(&url);
        let body = json!({"model": model, "max_tokens": 16,
            "messages": [{"role": "user", "content": "Say ok"}]});
        let mut reply = with_key(request, &url, Some(key))
            .send_json(&body)
            .context("cannot connect")?;
        let status = reply.status().as_u16();
        let text = reply.body_mut().read_to_string().unwrap_or_default();
        // Gemini answers 400 for a wrong key. A busy model says nothing about the key.
        if status == 401 || status == 403 || text.to_lowercase().contains("api key not valid") {
            bail!(
                "{} does not accept this key: {}",
                self.name,
                explain(status, &text)
            );
        }
        Ok(())
    }

    fn first<'a>(&self, models: &'a [Model]) -> Option<&'a Model> {
        let wanted = self.defaults.iter();
        wanted
            .filter_map(|d| models.iter().find(|m| m.id == *d))
            .chain(models)
            .next()
    }
}

/// What the app and the CLI show for each connector.
pub fn overview(config: &Config) -> Vec<Value> {
    ALL.iter()
        .map(|c| {
            json!({"id": c.id, "name": c.name, "about": c.about, "key_page": c.key_page,
                "base_url": c.base_url, "connected": c.key(config).is_some()})
        })
        .collect()
}

/// Checks and saves a key, and sets up a model. Returns that model's name in MaaX
/// and the models on offer.
pub fn connect(file: Option<&Path>, id: &str, key: &str) -> Result<(String, Vec<Model>)> {
    let connector = find(id)?;
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("that is not a key. Copy it from {}", connector.key_page);
    }
    let models = connector.models(key)?;
    let first = connector
        .first(&models)
        .context("this key has no models that can chat")?;
    connector.test(key, &first.id)?;
    keys::set(connector.key_name, key)?;
    let config = Config::load(file)?;
    let ready = config
        .backends
        .iter()
        .find(|b| connector.mine(b) && !b.paused);
    let name = match ready {
        Some(backend) => backend.name.clone(),
        None => add(file, connector, first, connector.key_name)?,
    };
    Ok((name, models))
}

/// Sets up a model of a connected service, or finds it if it already is.
pub fn use_model(file: Option<&Path>, id: &str, model: &str) -> Result<String> {
    let connector = find(id)?;
    let config = Config::load(file)?;
    let (key_name, key) = connector
        .key(&config)
        .with_context(|| format!("{} is not connected yet", connector.name))?;
    let there = |b: &&Backend| connector.mine(b) && b.model == model;
    if let Some(backend) = config.backends.iter().find(there) {
        if backend.paused {
            edit(file, |list| {
                for table in list.iter_mut() {
                    if table.get("name").and_then(Item::as_str) == Some(&backend.name) {
                        table.remove("paused");
                    }
                }
                Ok(())
            })?;
        }
        return Ok(backend.name.clone());
    }
    let models = connector.models(&key)?;
    let model = models
        .iter()
        .find(|m| m.id == model)
        .with_context(|| format!("{} has no model '{model}'", connector.name))?;
    add(file, connector, model, &key_name)
}

/// Deletes the key and the models that used it.
pub fn disconnect(file: Option<&Path>, id: &str) -> Result<()> {
    let connector = find(id)?;
    let config = Config::load(file)?;
    keys::delete(connector.key_name)?;
    let used = config.backends.iter().filter(|b| connector.mine(b));
    for name in used.filter_map(|b| b.api_key_env.as_deref()) {
        keys::delete(name)?;
    }
    edit(file, |list| {
        let address = |t: &Table| {
            t.get("base_url")
                .and_then(Item::as_str)
                .unwrap_or("")
                .to_string()
        };
        // The settings must keep one model, even one without a key.
        while list.len() > 1 {
            let Some(at) = list
                .iter()
                .position(|t| same_address(&address(t), connector.base_url))
            else {
                break;
            };
            list.remove(at);
        }
        Ok(())
    })
}

fn add(
    file: Option<&Path>,
    connector: &Connector,
    model: &Model,
    key_name: &str,
) -> Result<String> {
    let short = model.id.rsplit('/').next().unwrap_or(&model.id);
    let wanted = format!("{}: {short}", connector.name);
    let mut name = wanted.clone();
    edit(file, |list| {
        let taken = |name: &str| {
            list.iter()
                .any(|t| t.get("name").and_then(Item::as_str) == Some(name))
        };
        let mut number = 2;
        while taken(&name) {
            name = format!("{wanted} {number}");
            number += 1;
        }
        let mut table = Table::new();
        table["name"] = value(&name);
        table["base_url"] = value(connector.base_url);
        table["model"] = value(&model.id);
        table["api_key_env"] = value(key_name);
        if let Some(size) = model.context {
            table["context"] = value(size as i64);
        }
        if let Some(limit) = connector.max_tokens {
            table["max_tokens"] = value(limit);
        }
        list.push(table);
        Ok(())
    })?;
    Ok(name)
}

/// Changes the list of models in the settings.
fn edit(file: Option<&Path>, change: impl FnOnce(&mut ArrayOfTables) -> Result<()>) -> Result<()> {
    config::edit(file, |settings| {
        let list = settings
            .entry("backend")
            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .context("the settings have an unexpected layout")?;
        change(list)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_free_from_paid() {
        let openrouter = find("OpenRouter").unwrap();
        let model = |id: &str, price: &str| {
            json!({"id": id, "context_length": 262144, "supported_parameters": ["tools"],
                "pricing": {"prompt": price, "completion": price},
                "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]}})
        };
        let mut painter = model("painter", "0");
        painter["architecture"]["output_modalities"] = json!(["image"]);
        let list = json!({"data": [model("a-paid", "0.000001"), model("b:free", "0"), painter]});
        let models = openrouter.read(&list).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "b:free");
        assert_eq!(models[0].facts(), "free, 262k, images, tools");
        assert_eq!(models[1].price, "paid");

        let gemini = find("gemini").unwrap();
        let ids = [
            "models/gemini-helium",
            "models/gemini-neon",
            "models/gemini-9",
            "models/gemini-embedding-2",
            "models/veo-4",
        ];
        let list = json!({"data": ids.map(|id| json!({"id": id}))});
        let models = gemini.read(&list).unwrap();
        let shown: Vec<_> = models
            .iter()
            .map(|m| (m.id.as_str(), m.price.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("gemini-helium", "free with limits"),
                ("gemini-9", "price not listed"),
                ("gemini-neon", "paid"),
            ]
        );
    }

    #[test]
    fn adds_models_without_losing_settings() {
        let file = std::env::temp_dir().join(format!("maax-connect-{}.toml", std::process::id()));
        std::fs::write(
            &file,
            "# mine\n[[backend]]\nname = \"home\"\nbase_url = \"http://x\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let arena = find("arena").unwrap();
        let model = Model {
            id: "lab/one".into(),
            price: "paid".into(),
            context: Some(1000),
            tools: true,
            images: false,
        };
        assert_eq!(add(Some(&file), arena, &model, "K").unwrap(), "Arena: one");
        assert_eq!(
            add(Some(&file), arena, &model, "K").unwrap(),
            "Arena: one 2"
        );
        let text = std::fs::read_to_string(&file).unwrap();
        let config = Config::parse(&text).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(text.starts_with("# mine"));
        assert_eq!(config.backends[1].context, Some(1000));
        assert_eq!(config.backends[1].max_tokens, Some(8192));
    }

    #[test]
    fn every_connector_is_complete() {
        for c in &ALL {
            assert!(
                c.base_url.starts_with("https://") && !c.base_url.ends_with('/'),
                "{}",
                c.id
            );
            assert!(c.key_page.starts_with("https://"), "{}", c.id);
            assert_eq!(find(c.id).unwrap().name, c.name);
        }
    }
}
