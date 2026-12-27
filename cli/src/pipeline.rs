//! Fixed, resumable pipelines: each step asks a model or runs a program, and
//! produces one file. A step is skipped while its file exists and nothing it
//! depends on has changed.

use crate::backend::Manager;
use crate::media::{self, Picture};
use crate::process;
use crate::stream::Listener;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pipeline {
    name: String,
    /// Variables with default values. An empty default makes one required.
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(rename = "step")]
    steps: Vec<Step>,
    /// The folder of the pipeline file, available as `{{root}}`.
    #[serde(skip)]
    root: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    name: String,
    /// The file this step makes, inside the run folder.
    output: String,
    /// Ask a model; its answer becomes the output file.
    prompt: Option<String>,
    /// Or run a program: a list of program and arguments, without a shell.
    command: Option<Vec<String>>,
    /// Files in the run folder that a command reads. A change re-runs the step.
    #[serde(default)]
    inputs: Vec<String>,
    /// Pictures in the run folder to show with the prompt.
    #[serde(default)]
    images: Vec<String>,
    /// A video in the run folder: frames from all through it are shown.
    video: Option<String>,
    /// The prompt is a check: the pipeline stops unless the model answers PASS.
    #[serde(default)]
    check: bool,
    /// Use only this backend for the prompt.
    backend: Option<String>,
    /// Remove a ``` fence around the model's answer.
    #[serde(default)]
    strip_fences: bool,
    /// API key variables the command may see. They are hidden otherwise.
    #[serde(default)]
    env: Vec<String>,
    #[serde(default = "default_timeout")]
    timeout_secs: u64,
}

impl Step {
    /// The files this step depends on.
    fn files(&self) -> impl Iterator<Item = &String> {
        self.inputs.iter().chain(&self.images).chain(&self.video)
    }
}

/// Added to the prompt of a check.
const VERDICT: &str = "\n\nWrite only PASS or FAIL on the first line, then the reasons. \
    Answer FAIL if you find a problem or cannot tell.";
const FRAMES: usize = 6;

fn default_timeout() -> u64 {
    3600
}

impl Pipeline {
    pub fn load(path: &Path, vars: &BTreeMap<String, String>) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read pipeline {}", path.display()))?;
        let mut pipeline: Self = toml::from_str(&text)
            .with_context(|| format!("invalid pipeline {}", path.display()))?;
        pipeline.root = std::path::absolute(path)?
            .parent()
            .context("the pipeline has no folder")?
            .to_path_buf();
        for (key, value) in vars {
            match pipeline.vars.get_mut(key) {
                Some(slot) => *slot = value.clone(),
                None => bail!("the pipeline has no variable '{key}'"),
            }
        }
        if let Some((key, _)) = pipeline.vars.iter().find(|(_, v)| v.trim().is_empty()) {
            bail!("set the variable '{key}', for example --set {key}=...");
        }
        for step in &pipeline.steps {
            let name = &step.name;
            if step.prompt.is_some() == step.command.is_some() {
                bail!("step '{name}' needs either a prompt or a command");
            }
            if step.command.as_ref().is_some_and(|c| c.is_empty()) {
                bail!("step '{name}': command must name a program");
            }
            let looks = !step.images.is_empty() || step.video.is_some() || step.check;
            if step.command.is_some() && looks {
                bail!("step '{name}': images, video and check need a prompt");
            }
            for file in step.files().chain([&step.output]) {
                inside(file).with_context(|| format!("step '{name}'"))?;
            }
        }
        Ok(pipeline)
    }

    /// What will run, for the user to approve.
    pub fn describe(&self) -> String {
        let mut text = format!("{} {:?}\n", self.name, self.vars);
        for step in &self.steps {
            let what = match &step.command {
                Some(command) => format!("runs {command:?} (keys shared: {:?})", step.env),
                None => "asks the AI model".into(),
            };
            text += &format!("{} -> {}: {what}\n", step.name, step.output);
        }
        text
    }

    /// Runs the unfinished steps and returns the folder with the results.
    /// `stop` can end it early. Then it continues from there the next time.
    pub fn run(
        &self,
        base: &Path,
        backends: &mut Manager,
        secrets: &[String],
        stop: &AtomicBool,
    ) -> Result<PathBuf> {
        // The same variables always use the same folder; that is how a run resumes.
        let id = hash([json!(self.vars).to_string().as_bytes()]);
        let folder = base
            .join("runs")
            .join(format!("{}-{}", slug(&self.name), &id[..8]));
        std::fs::create_dir_all(&folder)?;
        let state_file = folder.join(".maax-state.json");
        let mut done: BTreeMap<String, String> = match std::fs::read_to_string(&state_file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };

        for (i, step) in self.steps.iter().enumerate() {
            let label = format!("[{}/{}] {}", i + 1, self.steps.len(), step.name);
            let output = folder.join(&step.output);
            let print = self
                .fingerprint(step, &folder)
                .with_context(|| format!("step '{}'", step.name))?;
            if done.get(&step.name) == Some(&print) && output.is_file() {
                eprintln!("{label}: already done");
                continue;
            }
            eprintln!("{label}: running...");
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Move an old result away, so it cannot be mistaken for a new one.
            if output.exists() {
                let mut old = output.clone().into_os_string();
                old.push(".prev");
                std::fs::rename(&output, old)?;
            }
            self.run_step(step, &folder, &output, backends, secrets, stop)
                .with_context(|| format!("step '{}' failed; run again to resume", step.name))?;
            done.insert(step.name.clone(), print);
            replace(&state_file, &serde_json::to_string_pretty(&done)?)?;
        }
        Ok(folder)
    }

    fn run_step(
        &self,
        step: &Step,
        folder: &Path,
        output: &Path,
        backends: &mut Manager,
        secrets: &[String],
        stop: &AtomicBool,
    ) -> Result<()> {
        if let Some(prompt) = &step.prompt {
            let mut prompt = self.render(prompt, folder)?;
            if step.check {
                prompt += VERDICT;
            }
            let mut pictures = Vec::new();
            for image in &step.images {
                pictures.push(Picture::open(&folder.join(image))?);
            }
            if let Some(video) = &step.video {
                pictures.extend(media::frames(&folder.join(video), FRAMES)?);
            }
            let messages = [media::message(&prompt, &pictures)];
            let reply = backends.chat(
                &messages,
                &json!([]),
                step.backend.as_deref(),
                &mut Listener {
                    hear: &mut |_| {},
                    stop,
                },
            )?;
            if reply.truncated {
                bail!("the answer was cut off by the model's output limit");
            }
            let mut text = reply.text().trim();
            if step.strip_fences {
                text = strip_fences(text);
            }
            if text.is_empty() {
                bail!("the model returned an empty answer");
            }
            if step.check && !passed(text) {
                bail!("the check did not pass:\n{text}");
            }
            return replace(output, &format!("{text}\n"));
        }

        let words = step.command.as_ref().context("no command")?;
        let words = words
            .iter()
            .map(|w| self.render(w, folder))
            .collect::<Result<Vec<_>>>()?;
        let mut command = Command::new(&words[0]);
        command.args(&words[1..]).current_dir(folder);
        let hidden: Vec<String> = secrets
            .iter()
            .filter(|v| !step.env.contains(v))
            .cloned()
            .collect();
        let result = process::run_until(
            command,
            &hidden,
            Duration::from_secs(step.timeout_secs),
            stop,
        )?;
        if !result.success() {
            let lines: Vec<&str> = result.text.lines().collect();
            let tail = lines[lines.len().saturating_sub(15)..].join("\n");
            bail!("{}\n{tail}", result.describe());
        }
        if !output.is_file() {
            bail!("the command finished but did not create {}", step.output);
        }
        Ok(())
    }

    /// Changes whenever something that affects the step's result changes.
    fn fingerprint(&self, step: &Step, folder: &Path) -> Result<String> {
        let mut parts = vec![
            step.output.clone().into_bytes(),
            format!("{:?}{}{}", step.backend, step.strip_fences, step.check).into_bytes(),
        ];
        for text in step.prompt.iter().chain(step.command.iter().flatten()) {
            parts.push(self.render(text, folder)?.into_bytes());
        }
        for input in step.files() {
            parts.push(
                std::fs::read(folder.join(input))
                    .with_context(|| format!("cannot read input '{input}'"))?,
            );
        }
        Ok(hash(parts.iter().map(Vec::as_slice)))
    }

    /// Fills in `{{name}}`, `{{root}}` and `{{file:name}}`. Inserted text is not
    /// scanned again, so braces in a topic or an AI answer have no effect.
    fn render(&self, template: &str, folder: &Path) -> Result<String> {
        let mut out = String::new();
        let mut rest = template;
        while let Some((before, after)) = rest.split_once("{{") {
            let (key, tail) = after.split_once("}}").context("'{{' without '}}'")?;
            let key = key.trim();
            out += before;
            if key == "root" {
                out += &self.root.to_string_lossy();
            } else if let Some(file) = key.strip_prefix("file:") {
                inside(file)?;
                out += &std::fs::read_to_string(folder.join(file))
                    .with_context(|| format!("cannot read '{file}'"))?;
            } else {
                out += self
                    .vars
                    .get(key)
                    .with_context(|| format!("unknown variable '{key}'"))?;
            }
            rest = tail;
        }
        Ok(out + rest)
    }
}

fn inside(file: &str) -> Result<()> {
    let normal = |c| matches!(c, Component::Normal(_));
    if file.is_empty() || !Path::new(file).components().all(normal) {
        bail!("'{file}' must be a path inside the run folder");
    }
    Ok(())
}

/// Writes through a temporary file, so a crash cannot leave half a file.
fn replace(path: &Path, text: &str) -> Result<()> {
    let mut temp = path.to_path_buf().into_os_string();
    temp.push(".tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

fn hash<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn slug(name: &str) -> String {
    let safe = |c: char| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '-'
        }
    };
    name.chars().map(safe).collect()
}

fn passed(answer: &str) -> bool {
    let first = answer.lines().next().unwrap_or("");
    let word = first.trim_matches(|c: char| !c.is_alphanumeric());
    word.eq_ignore_ascii_case("pass")
}

fn strip_fences(text: &str) -> &str {
    let inner = text
        .strip_prefix("```")
        .and_then(|t| t.strip_suffix("```"))
        .and_then(|t| t.split_once('\n'));
    inner.map_or(text, |(_, body)| body.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(vars: &[(&str, &str)]) -> Pipeline {
        Pipeline {
            name: "Test".into(),
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            steps: vec![],
            root: PathBuf::from("/root"),
        }
    }

    #[test]
    fn renders_once() {
        let p = pipeline(&[("topic", "{{root}} & cats"), ("n", "3")]);
        let out = p.render("{{n}} on {{ topic }}!", Path::new(".")).unwrap();
        assert_eq!(out, "3 on {{root}} & cats!");
        assert!(p.render("{{nope}}", Path::new(".")).is_err());
        assert!(p.render("{{file:../secret}}", Path::new(".")).is_err());
    }

    #[test]
    fn keeps_files_in_the_run_folder() {
        assert!(inside("a/b.txt").is_ok());
        for bad in ["", "../x", "/etc/passwd", "a/../../x"] {
            assert!(inside(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn strips_only_whole_fences() {
        assert_eq!(strip_fences("```srt\n1\n2\n```"), "1\n2");
        assert_eq!(strip_fences("plain"), "plain");
    }

    #[test]
    fn reads_verdicts() {
        assert!(passed("PASS\nAll good") && passed("**Pass**"));
        for bad in ["FAIL", "", "PASS or FAIL", "I think it should pass"] {
            assert!(!passed(bad), "{bad}");
        }
    }

    #[test]
    fn example_pipeline_is_valid() {
        let vars = BTreeMap::from([("topic".to_string(), "tea".to_string())]);
        Pipeline::load(Path::new("examples/short-video.toml"), &vars).unwrap();
        assert!(Pipeline::load(Path::new("examples/short-video.toml"), &BTreeMap::new()).is_err());
    }
}
