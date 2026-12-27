mod acp;
mod agent;
mod attach;
mod backend;
#[cfg(feature = "computer")]
mod computer;
mod config;
mod connectors;
mod documents;
mod keys;
mod mcp;
mod media;
mod pipeline;
mod playwright;
mod process;
mod serve;
mod store;
mod stream;
mod telegram;
mod tools;
mod tui;
mod web;

use agent::Agent;
use anyhow::{Context, Result, bail};
use backend::Manager;
use clap::{Parser, Subcommand};
use config::Config;
use media::Picture;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use store::{Profile, Session};

/// An AI agent for your terminal, with backend fallback and video pipelines.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Use this config file instead of ~/.maax/config.toml
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Allow every file change and command without asking. Use with care.
    #[arg(long, global = true)]
    yes: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Chat with the agent (the default)
    Chat(Start),
    /// Run an agent for another program, using JSON lines
    #[command(hide = true)]
    Serve(Start),
    /// Work inside an editor that speaks the Agent Client Protocol, such as Zed
    Acp,
    /// Add or remove Model Context Protocol servers, which give the agent more tools
    Mcp {
        #[command(subcommand)]
        change: McpChange,
    },
    /// Turn browser_use, computer_use, browser_window or playwright on or off
    Switch {
        name: String,
        #[arg(action = clap::ArgAction::Set)]
        on: bool,
    },
    /// Do one task and exit
    Ask {
        task: String,
        /// A document, picture or other file to go with it. Can be given several times
        #[arg(long, visible_alias = "image")]
        file: Vec<PathBuf>,
    },
    /// Run a pipeline, or resume it where it stopped
    Run {
        pipeline: PathBuf,
        /// Set a pipeline variable: --set topic="black holes"
        #[arg(long = "set", value_name = "NAME=VALUE")]
        vars: Vec<String>,
    },
    /// Create, read, change and convert documents and pictures
    Doc {
        #[command(subcommand)]
        action: documents::Doc,
    },
    /// Talk to the agent from your phone, through your own Telegram bot
    Telegram {
        #[command(subcommand)]
        change: Option<TelegramChange>,
        /// The folder it works in, instead of the current one
        #[arg(long)]
        folder: Option<PathBuf>,
        /// Report as JSON lines, for other programs
        #[arg(long, hide = true)]
        json: bool,
    },
    /// Show which backends are live
    Status,
    /// Save or delete an API key in the system's credential store
    Key {
        #[command(subcommand)]
        change: KeyChange,
    },
    /// Connect an AI service with its key: maax connect gemini
    Connect { service: String },
    /// Delete a service's key and its models
    Disconnect { service: String },
    /// Set up a model of a connected service
    Use { service: String, model: String },
    /// The services MaaX knows, for other programs
    #[command(hide = true)]
    Connectors,
    /// List the models of a service or an API, for other programs
    #[command(hide = true)]
    Models {
        #[arg(long, conflicts_with = "url")]
        service: Option<String>,
        #[arg(long, required_unless_present = "service")]
        url: Option<String>,
        /// The saved key to use when none arrives on standard input
        #[arg(long)]
        key_name: Option<String>,
    },
    /// Write a starter config to ~/.maax/config.toml
    Init,
}

#[derive(clap::Args, Default)]
struct Start {
    /// Use an agent from ~/.maax/agents
    #[arg(long)]
    agent: Option<String>,
    /// Continue an earlier session by its id
    #[arg(long)]
    session: Option<String>,
    /// Work in this folder instead of the current one. With --session, it gives files
    /// and commands to a chat that could only talk
    #[arg(long)]
    folder: Option<PathBuf>,
    /// Only talk: no files, no commands
    #[arg(long, conflicts_with_all = ["agent", "folder"])]
    no_tools: bool,
}

#[derive(Subcommand)]
enum TelegramChange {
    /// Save the token of your bot, which @BotFather in Telegram gives you
    Connect,
    /// Forget the bot and who may use it
    Disconnect,
    /// What is set up, for other programs
    #[command(hide = true)]
    State,
}

#[derive(Subcommand)]
enum McpChange {
    /// maax mcp add files npx -y some-server, or: maax mcp add web https://example.com/mcp
    Add {
        name: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    Remove {
        name: String,
    },
    /// Start the servers and show their tools
    List,
}

#[derive(Subcommand)]
enum KeyChange {
    /// Save a key, read from standard input: maax key set GEMINI_API_KEY
    Set { name: String },
    /// Delete a saved key
    Delete { name: String },
}

fn main() {
    if let Err(error) = start(Cli::parse()) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}

fn start(cli: Cli) -> Result<()> {
    match &cli.action {
        Some(Action::Init) => return init(),
        Some(Action::Key { change }) => return change_key(change),
        Some(Action::Models {
            service,
            url,
            key_name,
        }) => {
            return match (service, url) {
                (Some(service), _) => list_service(cli.config.as_deref(), service),
                (_, url) => list_models(url.as_deref().unwrap_or(""), key_name.as_deref()),
            };
        }
        Some(Action::Connect { service }) => {
            let service = connectors::find(service)?;
            eprintln!("Paste your key from {} and press Enter:", service.key_page);
            let mut key = String::new();
            std::io::stdin().lock().read_line(&mut key)?;
            let (name, _) = connectors::connect(cli.config.as_deref(), service.id, &key)?;
            println!("{name}");
            return Ok(());
        }
        Some(Action::Disconnect { service }) => {
            return connectors::disconnect(cli.config.as_deref(), service);
        }
        Some(Action::Use { service, model }) => {
            println!(
                "{}",
                connectors::use_model(cli.config.as_deref(), service, model)?
            );
            return Ok(());
        }
        Some(Action::Switch { name, on }) => {
            return config::switch(cli.config.as_deref(), name, *on);
        }
        Some(Action::Mcp { change }) => {
            let file = cli.config.as_deref();
            match change {
                McpChange::Add { name, command } => config::add_server(file, name, command)?,
                McpChange::Remove { name } => config::remove_server(file, name)?,
                McpChange::List => {
                    let config = Config::load(file)?;
                    let mut servers = mcp::Mcp::new(&config.servers, &config.secret_vars());
                    servers.refresh();
                    for (name, state) in servers.status() {
                        println!("{name}: {}", tools::visible(&state));
                    }
                }
            }
            return Ok(());
        }
        Some(Action::Telegram {
            change: Some(change),
            ..
        }) => {
            let file = cli.config.as_deref();
            match change {
                TelegramChange::Connect => {
                    eprintln!("Paste the token from @BotFather and press Enter:");
                    let mut token = String::new();
                    std::io::stdin().lock().read_line(&mut token)?;
                    let name = telegram::connect(&token)?;
                    println!("{name}");
                    eprintln!("Now run: maax telegram");
                }
                TelegramChange::Disconnect => telegram::disconnect(file)?,
                TelegramChange::State => println!("{}", telegram::state(&Config::load(file)?)),
            }
            return Ok(());
        }
        Some(Action::Doc { action }) => {
            let text = documents::run(action, &std::env::current_dir()?)?;
            println!("{}", tools::visible(&text));
            return Ok(());
        }
        Some(Action::Connectors) => {
            let config = Config::load(cli.config.as_deref())?;
            println!("{}", serde_json::json!(connectors::overview(&config)));
            return Ok(());
        }
        _ => {}
    }
    let config = Config::load(cli.config.as_deref())?;
    let mut backends = Manager::new(&config);
    let here = std::env::current_dir()?;
    let new_agent = |backends, folder: &Path| -> Result<Agent> {
        let mut tools = tools::Tools::new(folder, config.secret_vars(), cli.yes)?;
        tools.configure(&config);
        Ok(Agent::new(backends, tools, folder, config.max_steps))
    };
    let open = |backends, start: Start| -> Result<(Agent, Session)> {
        let mut earlier = start.session.as_deref().map(Session::load).transpose()?;
        let given = start.folder.map(std::path::absolute).transpose()?;
        let mut upgraded = false;
        if let (Some(session), Some(folder)) = (&mut earlier, &given) {
            if !session.plain {
                bail!(
                    "this session keeps its folder, {}",
                    session.folder.display()
                );
            }
            session.plain = false;
            session.folder = folder.clone();
            upgraded = true;
        }
        let plain = start.no_tools || earlier.as_ref().is_some_and(|s| s.plain);
        let name = start
            .agent
            .or(earlier.as_ref().and_then(|s| s.agent.clone()));
        let profile = match &name {
            Some(name) => Profile::load(name)?,
            None => Profile::default(),
        };
        let session = earlier.unwrap_or_else(|| {
            if plain {
                let folder = config::home().unwrap_or(here.clone());
                let _ = std::fs::create_dir_all(&folder);
                let mut session = Session::new(None, folder);
                session.plain = true;
                return session;
            }
            let folder = given.or(profile.folder.clone()).unwrap_or(here.clone());
            Session::new(name, folder)
        });
        let mut agent = new_agent(backends, &session.folder)?;
        if plain {
            agent.talk_only()?;
        }
        if upgraded {
            agent.now_has_tools();
        }
        agent.instruct(&profile.instructions);
        agent.backend = profile.backend;
        if let Some(tools) = profile.tools {
            agent.tools.allow_only(tools)?;
        }
        agent.restore(session.messages.clone());
        Ok((agent, session))
    };

    match cli.action.unwrap_or(Action::Chat(Start::default())) {
        // The full-screen interface, unless the input or output is not a terminal.
        Action::Chat(start)
            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() =>
        {
            let target = tui::Target {
                session: start.session,
                agent: start.agent,
                folder: start.folder,
                plain: start.no_tools,
            };
            let options = tui::Options {
                config: cli.config,
                yes: cli.yes,
            };
            tui::run(options, target)
        }
        Action::Chat(options) => {
            let (agent, session) = open(backends, options)?;
            chat(agent, session)
        }
        Action::Serve(options) => {
            let (agent, session) = open(backends, options)?;
            serve::run(agent, session, cli.config)
        }
        Action::Telegram { folder, json, .. } => {
            let start = Start {
                folder,
                ..Start::default()
            };
            telegram::run(move || open(backends, start), cli.config, json)
        }
        Action::Acp => acp::run(&|session, folder, servers| {
            let mut config = config.clone();
            config.servers.extend(servers.iter().cloned());
            let start = Start {
                session: session.map(String::from),
                folder: session.is_none().then(|| folder.to_path_buf()),
                ..Start::default()
            };
            let (mut agent, session) = open(Manager::new(&config), start)?;
            agent.tools.configure(&config);
            Ok((agent, session))
        }),
        Action::Ask { task, file } => {
            let mut agent = new_agent(backends, &here)?;
            let (task, pictures) = attach::gather(&task, &file, &mut agent.tools)?;
            println!("{}", agent.send(&task, &pictures)?);
            Ok(())
        }
        Action::Run { pipeline, vars } => {
            let vars = vars
                .iter()
                .map(|pair| {
                    let (key, value) = pair
                        .split_once('=')
                        .with_context(|| format!("'{pair}' is not NAME=VALUE"))?;
                    Ok((key.to_string(), value.to_string()))
                })
                .collect::<Result<_>>()?;
            let pipeline = pipeline::Pipeline::load(&pipeline, &vars)?;
            let folder = pipeline.run(
                &here,
                &mut backends,
                &config.secret_vars(),
                &Default::default(),
            )?;
            println!("{}", folder.display());
            Ok(())
        }
        Action::Status => {
            show_status(&backends);
            Ok(())
        }
        _ => unreachable!("handled above"),
    }
}

fn init() -> Result<()> {
    let path = config::default_path()?;
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    std::fs::create_dir_all(path.parent().context("no config folder")?)?;
    std::fs::write(&path, config::DEFAULT_CONFIG)?;
    println!("Wrote {}", path.display());
    Ok(())
}

fn change_key(change: &KeyChange) -> Result<()> {
    match change {
        KeyChange::Set { name } => {
            eprintln!("Paste the key and press Enter (it will be visible):");
            let mut key = String::new();
            std::io::stdin().lock().read_line(&mut key)?;
            keys::set(name, &key)?;
            println!("Saved {name}");
        }
        KeyChange::Delete { name } => {
            keys::delete(name)?;
            println!("Deleted {name}");
        }
    }
    Ok(())
}

fn list_service(config: Option<&Path>, service: &str) -> Result<()> {
    let service = connectors::find(service)?;
    let (_, key) = service
        .key(&Config::load(config)?)
        .with_context(|| format!("{} is not connected yet", service.name))?;
    println!("{}", serde_json::json!(service.models(&key)?));
    Ok(())
}

fn list_models(url: &str, key_name: Option<&str>) -> Result<()> {
    let mut key = String::new();
    std::io::stdin().lock().read_line(&mut key)?;
    let given = Some(key.trim().to_string()).filter(|k| !k.is_empty());
    let saved = || {
        let name = key_name?;
        std::env::var(name).ok().or_else(|| keys::get(name))
    };
    for model in backend::models(url, given.or_else(saved).as_deref())? {
        println!("{}", tools::visible(&model));
    }
    Ok(())
}

fn show_status(backends: &Manager) {
    for (name, state) in backends.status() {
        println!("{name}: {state}");
    }
}

fn chat(mut agent: Agent, mut session: Session) -> Result<()> {
    println!(
        "MaaX {} - /image FILE, /status, /clear, /quit",
        env!("CARGO_PKG_VERSION")
    );
    let mut pictures = Vec::new();
    loop {
        print!("\n> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(());
        }
        match line.trim() {
            "" => {}
            "/quit" | "/exit" => return Ok(()),
            "/status" => show_status(&agent.backends),
            "/clear" => {
                agent.clear();
                session = Session::new(session.agent, session.folder);
                println!("Started a new conversation.");
            }
            line if line.starts_with("/image ") => {
                let file = line["/image ".len()..].trim().trim_matches('"');
                match Picture::open(Path::new(file)) {
                    Ok(picture) => {
                        println!("Attached {}. Now type your question.", picture.name);
                        pictures.push(picture);
                    }
                    Err(error) => eprintln!("Error: {error:#}"),
                }
            }
            text => match agent.send(text, &pictures) {
                Ok(answer) => {
                    pictures.clear();
                    println!("\n{answer}");
                    if let Err(error) = session.save(&agent.record()) {
                        eprintln!("[maax] cannot save the history: {error:#}");
                    }
                }
                Err(error) => eprintln!("Error: {error:#}"),
            },
        }
    }
}
