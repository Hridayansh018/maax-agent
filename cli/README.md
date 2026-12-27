# MaaX

An AI agent for your terminal, written in Rust. It chats, edits files, runs
commands and drives video pipelines, and it keeps working when one AI provider
runs out of quota.

- **Backend fallback:** Gemini, OpenRouter or any OpenAI-compatible API, tried in order.
- **Starts your own model:** checks whether a self-hosted model is live, starts it if not, and waits.
- **Sees pictures:** attach images, or let the agent look at images and video frames.
- **Asks first:** file changes and commands need your approval.
- **Resumable pipelines:** finished steps are not run, or paid for, twice.

## Install

You need [Rust](https://rustup.rs). From this folder:

```sh
cargo install --path . --locked
```

On Windows, Rust also needs either the Visual Studio C++ Build Tools (MSVC
toolchain) or a full MinGW-w64 GCC on your PATH (GNU toolchain). Linux needs the
OpenSSL development package.

## Set up

Set at least one key as an environment variable:

| Variable | Where to get it |
|---|---|
| `GEMINI_API_KEY` | [Google AI Studio](https://aistudio.google.com/apikey) |
| `OPENROUTER_API_KEY` | [OpenRouter](https://openrouter.ai/keys) |

Or save it in the system's credential store with `maax key set GEMINI_API_KEY`.

Free plans may use what you send to improve the provider's products. Do not send
private data through them.

## Use

```sh
maax                          # open the full-screen chat
maax ask "explain src/main.rs"
maax status                   # which backends are live?
maax init                     # write ~/.maax/config.toml to customize
maax run examples/short-video.toml --set topic="why the sky is blue"
```

The example needs [ffmpeg](https://ffmpeg.org) and makes a captioned 30-second
video in `runs/`. If a step fails, run the same command to continue from there.

To ask about pictures, use `maax ask "what is wrong here?" --file photo.jpg`, or
`/image photo.jpg` in a chat. The agent can also open images and videos itself
(videos need ffmpeg). The model has to support images. Pictures are shrunk before
they are sent, without hidden details such as location, and are not saved in the
history. A model can misread a picture, and cannot prove that one is genuine.

### In the chat

Type `/` to see the commands, for example:

| Command | What it does |
|---|---|
| `/connect`, `/models` | Connect an AI service, and choose from its models |
| `/model` | Switch between the models you have set up |
| `/context` | Show tokens and how full the context is. `/context 32k` sets the size |
| `/compact` | Summarize the chat to make room |
| `/clear`, `/resume` | Start a new chat, or continue an earlier one |
| `/agent`, `/cd FOLDER` | Switch agent or folder |
| `/copy`, `/export` | Copy the last answer, or save the chat |
| `/help`, `/exit` | Show everything, or leave |

`/file report.pdf` attaches a document or another file, and `/image photo.jpg` an image.
`@name` mentions a file, `!command` runs a command yourself, Esc stops the agent.
Use `maax chat --no-tools` to only talk, without files or commands. To give such a chat
tools later, continue it with `--session ID --folder FOLDER`, or open it in the desktop
app.

## Connect AI services

`/connect` in the chat, or `maax connect gemini`, asks for the key of a service and
sets up a model. `/models` lists every model of your services: type `free` to see the
free ones, or `free images` for free ones that see pictures. `/disconnect` deletes the
key again. MaaX knows Gemini, OpenRouter, Groq, NVIDIA, OpenAI, Anthropic, DeepSeek,
Mistral, xAI, Cerebras and Arena. Anything else that speaks the OpenAI format can be
added to `~/.maax/config.toml` or in the desktop app.

## More tools

- **Helpers:** the agent can give parts of a large job to helpers (`run_agent`), also
  to agents you set up. They follow the same rules and ask you the same questions.
- **MCP servers:** `/mcp add files npx -y some-server`, or `/mcp add web
  https://example.com/mcp`, gives the agent the tools of a
  [Model Context Protocol](https://modelcontextprotocol.io) server. `/mcp` lists them. A server
  starts when one of its tools is needed; `/mcp` also asks for its newest tools.
- **Websites:** it reads pages as clean text without a browser, also long ones and PDFs,
  and up to 30 pages of one site at a time. It asks for every new site, and leaves out
  what a site's `robots.txt` asks programs not to crawl.
- **Browser:** `/browser on` lets it use pages in Chrome, Edge, Brave or Chromium, in
  a profile of its own. The browser runs hidden. The desktop app shows it on its Browser
  page, or put `browser_window = true` in the settings to see a window. It asks for every
  new site and does not fill in password fields.
- **Playwright:** `/playwright on` lets
  [Playwright](https://github.com/microsoft/playwright-mcp) drive that browser, for longer
  automations. It needs [Node.js](https://nodejs.org) 20 or newer, which downloads
  Playwright when it is first used. The same questions are asked, and code is shown
  before it runs. It starts only when the agent needs it.
- **Computer:** `/computer on` lets it see your main screen and use the mouse and
  keyboard, on Windows, macOS and Linux (X11). It asks before each kind of action.
- **Projects:** instructions in a folder's [AGENTS.md](https://agents.md) are followed.

## Use it in an editor

`maax acp` speaks the [Agent Client Protocol](https://agentclientprotocol.com). In Zed,
for example, add this to the settings:

```json
{ "agent_servers": { "MaaX": { "command": "maax", "args": ["acp"] } } }
```

## Agents and history

An agent is a file such as `~/.maax/agents/Writer.toml`. Every line is optional:

```toml
instructions = "Write short, friendly video scripts."
folder = "D:/videos"
backend = "gemini"                     # default: any that works
tools = ["read_file", "write_file"]    # default: all
```

Start it with `maax chat --agent Writer`. Chats are saved in `~/.maax/sessions`,
including the files the agent read, and continue with `maax chat --session ID`.
To skip a backend for a while, add `paused = true` to it in the config.

## Documents

`maax doc` works with Word, PDF, PowerPoint, Markdown, text, CSV, web pages, SVG and
pictures. In the chat, `/doc` does the same in the folder of the chat.

| Command | What it does |
|---|---|
| `maax doc list [FOLDER]` | Show the documents in a folder |
| `maax doc read FILE` | Show what a document says |
| `maax doc new FILE --from TEXT` | Create one from Markdown, or a picture from SVG. `-` reads standard input |
| `maax doc edit FILE ...` | `--replace OLD NEW`, `--append TEXT`, `--pages 1,3-5`, `--turn 90`, `--width 800`, `--crop 0,0,400,300`, `--flip across`, `--to OTHER` |
| `maax doc convert FILE NEW` | Convert. Pages that become pictures are numbered |
| `maax doc join FILE FILE NEW` | Join documents into one |
| `maax doc versions FILE` | Show earlier versions, and bring one back with `restore FILE NUMBER` |
| `maax doc rename`, `copy`, `delete`, `open` | Manage files. `delete` uses the trash |

In Markdown, `---` starts a new slide and `<!-- page break -->` a new page.

## Telegram

`maax telegram connect` saves the token of your bot, and `maax telegram` runs it until
you close the terminal. The first time, it shows a code: whoever sends it to the bot
becomes its owner. Use `--folder` to choose where it works, and
`maax telegram disconnect` to forget the bot.

In the chat with the bot: `/new`, `/stop`, `/model`, `/files` and `/help`.

## Pipelines

Each step makes one file, either by asking a model (`prompt`) or by running a
program (`command`). See [the example](examples/short-video.toml).

- `{{name}}` inserts a variable, `{{file:script.md}}` an earlier result, and
  `{{root}}` the pipeline's own folder.
- List the files a command reads in `inputs`, so that the step runs again when
  they change. You can edit any result by hand and re-run.
- A prompt can look at results with `images = ["scene.png"]` or `video = "video.mp4"`.
  Add `check = true` to stop the pipeline unless the model answers PASS.
- Commands run without a shell and cannot see your API keys, unless the step
  lists them in `env`.

`maax run` does not ask before running a pipeline's commands. Only run pipeline
files you trust.

## Safety

- Reading files in the current folder needs no approval, and what the agent
  reads is sent to the AI provider. Files outside it and `.env` files need approval.
  "Always" then covers the folder the file is in, but never files that usually hold keys.
- `--yes` turns every approval off. Use it only where damage does not matter.
- Approved commands run with your full permissions. MaaX is not a sandbox.
- Settings are never read from the current project, since they decide where your
  keys are sent.

## License

MIT
