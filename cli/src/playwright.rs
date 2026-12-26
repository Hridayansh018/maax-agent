//! Playwright, Microsoft's browser automation, as an MCP server that drives MaaX's
//! own browser: https://github.com/microsoft/playwright-mcp. It needs Node.js, which
//! downloads it once.

use crate::config;
use crate::mcp::Server;
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const NAME: &str = "playwright";
/// A fixed version, so that nobody can change what runs here.
const PACKAGE: &str = "@playwright/mcp@0.0.88";

/// The server for the settings, or nothing if there is no place for the browser.
pub fn server() -> Option<Server> {
    let home = config::home().ok()?;
    let port = maax_browser::port(&home.join("browser")).ok()?;
    let mut env = BTreeMap::new();
    let mut command = match node() {
        Some((node, npx)) => {
            // Programs that npx starts look for Node on the PATH.
            let folder = node.parent().map(Path::to_path_buf);
            let path = std::env::var_os("PATH").unwrap_or_default();
            let all = folder.into_iter().chain(std::env::split_paths(&path));
            if let Ok(all) = std::env::join_paths(all) {
                env.insert("PATH".into(), all.to_string_lossy().into_owned());
            }
            vec![shown(&node), shown(&npx)]
        }
        // Says that it is missing when it is started.
        None => vec!["npx".into()],
    };
    let files = shown(&home.join("browser-files"));
    let address = format!("http://127.0.0.1:{port}");
    let rest = [
        "-y",
        PACKAGE,
        "--cdp-endpoint",
        &address,
        "--output-max-size",
        "20000000",
        "--output-dir",
    ];
    command.extend(rest.map(String::from));
    command.push(files);
    Some(Server {
        name: NAME.into(),
        command: Some(command),
        env,
        ..Server::default()
    })
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Node and its npx. Programs that start from a menu often do not have the PATH of
/// a terminal, so this also looks where version managers put them.
fn node() -> Option<(PathBuf, PathBuf)> {
    let file = format!("node{}", std::env::consts::EXE_SUFFIX);
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut places: Vec<PathBuf> = std::env::split_paths(&path).collect();
    places.extend(var("ProgramFiles").map(|p| p.join("nodejs")));
    places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let user = std::env::home_dir().unwrap_or_default();
    for (versions, inside) in [
        (
            var("APPDATA").map(|p| p.join("fnm/node-versions")),
            "installation",
        ),
        (
            Some(user.join(".local/share/fnm/node-versions")),
            "installation/bin",
        ),
        (
            Some(user.join("Library/Application Support/fnm/node-versions")),
            "installation/bin",
        ),
        (Some(user.join(".nvm/versions/node")), "bin"),
        (var("NVM_HOME"), ""),
    ] {
        let found = versions.and_then(|v| std::fs::read_dir(v).ok());
        let mut found: Vec<_> = found
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        // The newest first.
        found.sort_by_key(|p| std::cmp::Reverse(number(p)));
        places.extend(found.into_iter().map(|p| p.join(inside)));
    }
    places.into_iter().find_map(|place| {
        let node = place.join(&file);
        let npx = ["node_modules", "../lib/node_modules"]
            .map(|m| place.join(m).join("npm/bin/npx-cli.js"))
            .into_iter()
            .find(|n| n.is_file())?;
        node.is_file().then_some((node, npx))
    })
}

/// v26.13.0 as numbers that can be compared.
fn number(folder: &Path) -> Vec<u32> {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let parts = name.trim_start_matches('v').split('.');
    parts.map(|p| p.parse().unwrap_or(0)).collect()
}

/// What to ask the user before a step.
#[derive(Debug, PartialEq)]
pub struct Question {
    pub key: String,
    pub action: String,
    pub detail: String,
}

/// `page` is the last description of the page, which gives everything on it a short
/// name such as e21.
pub fn question(tool: &str, args: &Value, site: Option<&str>, page: &str) -> Result<Question> {
    let mut detail = serde_json::to_string_pretty(args)?;
    let mut on_page = Vec::new();
    names(args, &mut |name| on_page.extend(line_of(page, name)));
    if !on_page.is_empty() {
        detail = format!("{}\n{detail}", on_page.join("\n"));
    }
    let word = |key: &str| args[key].as_str().unwrap_or("").to_string();
    let here = site.unwrap_or("the open page");
    let step = tool
        .strip_prefix("browser_")
        .unwrap_or(tool)
        .replace('_', " ");
    // Everything a page is told ends up at the page, so passwords stay with the user.
    let fields = args["fields"].as_array().into_iter().flatten();
    let named = [word("element"), word("target"), on_page.join(" ")]
        .into_iter()
        .chain(fields.map(|f| format!("{} {}", f["name"], f["element"])));
    if ["browser_type", "browser_fill_form"].contains(&tool)
        && named
            .into_iter()
            .any(|n| n.to_lowercase().contains("password"))
    {
        bail!(
            "nothing was filled in: passwords are for the user to type. Ask them to do it on the Browser page, and fill in the other fields without it"
        );
    }
    let new_tab = tool == "browser_tabs" && !word("url").is_empty();
    if tool == "browser_navigate" || new_tab {
        let url = word("url");
        let site = maax_browser::site(&url)?;
        return Ok(Question {
            key: format!("site:{site}"),
            action: format!("Open {site} in the browser"),
            detail: url,
        });
    }
    if tool == "browser_tabs" && word("action") == "select" {
        // It may be one of the user's own.
        return Ok(Question {
            key: format!("playwright:{detail}"),
            action: "Go to another tab of the browser and read it".into(),
            detail,
        });
    }
    let code = ["code", "function", "expression"]
        .map(word)
        .into_iter()
        .find(|c| !c.is_empty());
    if let Some(code) = code {
        return Ok(Question {
            key: format!("playwright:{here}:{code}"),
            action: format!("Run this code on {here}"),
            detail: code,
        });
    }
    if tool == "browser_file_upload" {
        return Ok(Question {
            key: format!("playwright:{here}:{detail}"),
            action: format!("Send these files to {here}"),
            detail,
        });
    }
    Ok(Question {
        key: format!("use-site:{here}"),
        action: format!("Playwright on {here}: {step}"),
        detail,
    })
}

/// Every text in the arguments that may be the short name of something.
fn names<'a>(args: &'a Value, found: &mut impl FnMut(&'a str)) {
    match args {
        Value::String(text) if text.len() < 12 => found(text),
        Value::Array(list) => list.iter().for_each(|v| names(v, found)),
        Value::Object(map) => map.values().for_each(|v| names(v, found)),
        _ => {}
    }
}

/// How the page describes what has this short name.
fn line_of(page: &str, name: &str) -> Option<String> {
    let mark = format!("[ref={name}]");
    let line = page.lines().find(|l| l.contains(&mark))?;
    let line = line.split(&mark).next().unwrap_or("");
    Some(
        line.trim()
            .trim_start_matches("- ")
            .trim()
            .chars()
            .take(200)
            .collect(),
    )
}

/// Steps that only look at the page the user already allowed.
pub fn only_looks(tool: &str, args: &Value) -> bool {
    let looks = [
        "browser_snapshot",
        "browser_take_screenshot",
        "browser_wait_for",
        "browser_console_messages",
        "browser_network_requests",
        "browser_resize",
        "browser_close",
        "browser_find",
    ];
    // A file name would write where the agent wants.
    (looks.contains(&tool) && args["filename"].is_null())
        || (tool == "browser_tabs" && args["action"] == "list")
}

/// Most answers only name a file with the description of the page.
pub fn lacks_page(answer: &str) -> bool {
    answer.contains("- [Snapshot](")
}

/// Puts the description into the answer.
pub fn with_page(answer: &str, page: &str) -> String {
    let before = answer.split("### Snapshot").next().unwrap_or("");
    let snapshot = page.find("### Snapshot").map_or(page, |at| &page[at..]);
    format!("{before}{snapshot}")
}

/// The site that an answer says is open now.
pub fn site(answer: &str) -> Option<String> {
    let line = answer
        .lines()
        .filter_map(|l| l.split_once("Page URL: "))
        .next_back();
    maax_browser::site(line?.1.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAGE: &str =
        "- textbox \"Your Password\" [ref=e8]\n  - button \"Buy now\" [ref=e21] [cursor=pointer]";

    #[test]
    fn asks_like_our_own_browser() {
        let ask = |tool: &str, args: Value| question(tool, &args, Some("x.org"), PAGE);
        let open = ask("browser_navigate", json!({"url": "https://Example.com/a"})).unwrap();
        assert_eq!(
            (open.key.as_str(), open.detail.as_str()),
            ("site:example.com", "https://Example.com/a")
        );
        assert!(ask("browser_navigate", json!({"url": "file:///C:/x"})).is_err());
        let click = ask("browser_click", json!({"element": "Buy"})).unwrap();
        assert_eq!(
            (click.key.as_str(), click.action.as_str()),
            ("use-site:x.org", "Playwright on x.org: click")
        );
        let click = ask("browser_click", json!({"target": "e21"})).unwrap();
        assert!(
            click.detail.starts_with("button \"Buy now\"\n"),
            "{}",
            click.detail
        );
        let code = ask("browser_evaluate", json!({"function": "() => 1"})).unwrap();
        assert!(code.key.contains("() => 1") && code.action.contains("Run this code"));
        for (tool, args) in [
            (
                "browser_type",
                json!({"element": "Password field", "text": "x"}),
            ),
            (
                "browser_fill_form",
                json!({"fields": [{"name": "Your password", "value": "x"}]}),
            ),
        ] {
            assert!(
                ask(tool, args)
                    .unwrap_err()
                    .to_string()
                    .contains("passwords")
            );
        }
        assert!(only_looks("browser_snapshot", &json!({})));
        assert!(!only_looks(
            "browser_take_screenshot",
            &json!({"filename": "a.png"})
        ));
        assert!(!only_looks(
            "browser_tabs",
            &json!({"action": "select", "index": 1})
        ));
        let answer = "### Page\n- Page URL: https://a.org/x\n- Page Title: A";
        assert_eq!(site(answer).as_deref(), Some("a.org"));
    }

    #[test]
    fn gives_the_page_instead_of_a_file() {
        let answer = "### Page\n- Page URL: https://a.org\n### Snapshot r1\n- [Snapshot](x.yml)";
        assert!(lacks_page(answer));
        let page =
            "### Page\n- Page URL: https://a.org\n### Snapshot r1\n```yaml\n- button [ref=e1]\n```";
        assert_eq!(with_page(answer, page), page);
        assert!(!lacks_page(page));
    }

    #[test]
    fn prefers_the_newest_version() {
        assert!(number(Path::new("x/v26.13.0")) > number(Path::new("x/v9.99.1")));
    }
}
