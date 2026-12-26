<p align="center"><img src="docs/logo.svg" width="96" alt="MaaX logo"></p>
<h1 align="center">MaaX</h1>
<p align="center">An open-source AI agent for your PC that asks before it acts.<br>
A desktop app and a terminal program, written in Rust.</p>
<p align="center">
<a href="https://github.com/Hridayansh018/maax-agent/actions/workflows/ci.yml"><img src="https://github.com/Hridayansh018/maax-agent/actions/workflows/ci.yml/badge.svg" alt="Test results"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-1f62d6" alt="MIT license"></a>
<a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/contributions-welcome-1f62d6" alt="Contributions welcome"></a>
</p>
<p align="center">
<a href="https://hridayansh018.github.io/maax-agent/">Website</a> |
<a href="#install">Install</a> |
<a href="#first-steps">First steps</a> |
<a href="cli/README.md">Terminal guide</a> |
<a href="CONTRIBUTING.md">Contribute</a>
</p>

![The MaaX desktop app with a chat about a video plan](docs/images/chat.png)

MaaX chats, edits files, runs commands, makes documents, looks at images and videos,
and drives video pipelines. You can also write to it from your phone, through Telegram. You choose the AI models: connect Gemini, OpenRouter, Groq, your
own Ollama server or any other API in the OpenAI format. When one fails or runs out
of quota, MaaX tries the next.

## Contents

- [What it can do](#what-it-can-do)
- [Install](#install)
- [First steps](#first-steps)
- [Connect AI models](#connect-ai-models)
- [Commands](#commands)
- [Documents](#documents)
- [From your phone](#from-your-phone)
- [Video pipelines](#video-pipelines)
- [Tools and standards](#tools-and-standards)
- [Safety and privacy](#safety-and-privacy)
- [How it is built](#how-it-is-built)
- [Status](#status)
- [Contribute](#contribute)

## What it can do

| | |
|---|---|
| **Work on files** | Reads, writes and edits files in the folder you choose |
| **Make documents** | Creates, changes and converts Word, PDF, PowerPoint, Markdown and pictures |
| **Run commands** | Shows you the command first, and marks risky ones |
| **Read and see** | Attach PDF, Word, PowerPoint and text files, or images. It also looks at frames from videos |
| **Make videos** | Runs pipelines step by step, and continues after a failure |
| **Read the web** | Reads whole pages and several pages of a site as clean text |
| **Use a browser** | Has a browser inside the app that you and the agent share. Can use Playwright. Off by default for agents |
| **Use the computer** | Sees the screen and uses mouse and keyboard. Off by default |
| **Share the work** | Gives parts of a large job to helper agents |
| **Answer your phone** | Works on this PC while you write to your own Telegram bot |
| **Fall back** | Moves on to the next model when one is busy or out of quota |

## Install

Installers are on the [Releases page](https://github.com/Hridayansh018/maax-agent/releases).
You can also [build it from the source](#from-the-source).

### Windows

Run `MaaX-VERSION-windows-setup.exe`. It installs for your account only, needs no
administrator rights, and adds MaaX to the Start menu, the right-click menu of
folders, and your PATH. Remove it under **Settings > Apps**.

The installer is not signed, so Windows may say that it protected your PC. If you
trust it, choose **More info > Run anyway**.

### macOS

Open the `.dmg` for your Mac (Apple or Intel) and drag MaaX to Applications. The app
is not signed by Apple. If macOS blocks it, try to open it once, then allow it under
**System Settings > Privacy & Security**.

### Linux

You need Ubuntu 24.04, Debian 13 or something as new. On Debian and Ubuntu, install
the `.deb` file with `sudo apt install ./FILE.deb`. On others, unpack the `.tar.gz`
file and run `./install.sh`, which installs for your account only.

`SHA256SUMS.txt` on the Releases page lets you check any download.

### From the source

You need [Rust](https://rustup.rs) and Git. On Linux, run
`bash packaging/linux-libraries.sh` first. It uses `apt` and `sudo`.

```sh
git clone https://github.com/Hridayansh018/maax-agent.git
cd maax-agent
cargo install --path cli --locked
cargo install --path desktop --locked
```

Then type `maax` for the terminal program, or `maax-desktop` for the app.

## First steps

1. Get a key from an AI service. [Gemini](https://aistudio.google.com/apikey) has a
   free plan with limits.
2. In the app, open **Settings > Connectors**, choose the service and paste the key.
   In the terminal, start `maax` and type `/connect`.
3. Open a folder, and ask for something: "Turn notes.md into captions for a short".
4. Read each request, and allow or refuse it.

## Connect AI models

![The connectors page of the desktop app](docs/images/connectors.png)

You only enter a key. MaaX finds the models of the service and shows which are free
or paid, where it knows the price.

| Service | About |
|---|---|
| Gemini, Groq | Free with limits |
| OpenRouter | Hundreds of models, some free |
| NVIDIA | Free for testing |
| OpenAI, Anthropic, DeepSeek, xAI, Cerebras, Arena | Paid |
| Mistral | See the service for prices |

Plans change, so check with the service. In the model list, type `free` to see the
free models, or `free images` for free ones that see pictures.

**Your own model:** any server that speaks the OpenAI format works, such as
[Ollama](https://ollama.com). Add it under **Settings > Your models**, or in the
[configuration file](cli/examples/config.toml). MaaX can also start such a server
when you need it.

## Commands

```sh
maax                              # full-screen chat
maax ask "explain src/main.rs"    # one question
maax ask "what is this?" --file report.pdf
maax status                       # which models answer right now?
maax run short-video.toml         # run a pipeline
maax doc convert plan.docx plan.pdf
maax telegram                     # answer in Telegram
```

In the chat, type `/` to see every command:

| Command | What it does |
|---|---|
| `/connect`, `/models` | Add an AI service, and choose from its models |
| `/model` | Switch between the models you have set up |
| `/context`, `/compact` | See how full the context is, and make room |
| `/clear`, `/resume` | Start a new chat, or continue an earlier one |
| `/doc` | List, read, create, change and convert documents |
| `/mcp`, `/browser`, `/playwright`, `/computer` | Add tools, and turn them on or off |
| `/help`, `/exit` | Show everything, or leave |

The [terminal guide](cli/README.md) has the rest.

## Documents

Open **Documents** in the app, use `maax doc` in a terminal, or just ask: "Turn
notes.md into slides and a PDF". It all happens on your PC, without Office.

| Type | What works |
|---|---|
| Word (`.docx`), PDF, PowerPoint (`.pptx`) | Create from Markdown, read, change, add to, convert, join |
| Markdown, text, CSV, web pages | Create and edit |
| SVG | Create and edit, and draw as PNG, JPEG, ICO, WebP, GIF, BMP or PDF |
| PNG, JPEG, ICO, WebP, GIF, BMP | Resize, cut, turn, flip, convert |

- **Files MaaX made** keep their text inside, so you can edit them again at any time.
- **Files from other programs** are changed in place, so their layout stays: replace
  text, add to the end, or arrange slides and PDF pages. The text of such a PDF cannot
  be replaced. Make a Word copy of its text instead, which loses the layout.
- **Earlier versions** are kept each time MaaX changes a document. The last 20 of each
  file are in the `versions` folder beside your settings.
- Converting reads text, tables, lists, links and pictures. Fonts, columns, charts and
  comments of files from other programs do not come along.

```sh
maax doc new plan.pptx --from notes.md
maax doc edit report.docx --replace "2025" "2026"
maax doc edit scan.pdf --pages 1,3-5 --turn 90 --to short.pdf
maax doc convert logo.svg logo.ico
maax doc join cover.pdf report.docx photo.jpg all.pdf
```

## From your phone

MaaX can answer in Telegram while it runs on your PC.

1. In Telegram, send `/newbot` to [@BotFather](https://t.me/BotFather). It gives you a
   token for a bot of your own.
2. In the app, paste it under **Settings > Telegram** and start the bot. In a terminal,
   run `maax telegram connect`, and then `maax telegram`.
3. Send the bot the code that MaaX shows. From then on it answers only you.

You can send photos and files up to 20 MB, and get files back. Before MaaX changes
files or runs commands, it asks with buttons in the chat. Telegram can read what you
write to a bot, so do not send passwords.

## Video pipelines

A pipeline is a small file. Each step makes one result, either with a model or with a
program such as [ffmpeg](https://ffmpeg.org):

```toml
[[step]]
name = "captions"
output = "captions.srt"
prompt = "Turn this narration into SRT captions: {{file:script.md}}"

[[step]]
name = "video"
output = "video.mp4"
inputs = ["captions.srt"]
command = ["ffmpeg", "-i", "background.mp4", "-vf", "subtitles=captions.srt", "video.mp4"]
```

Finished steps are not run, or paid for, again. The
[complete example](cli/examples/short-video.toml) writes a script, makes captions,
renders a 30-second video, and lets a model check the result.

## Tools and standards

- **[Model Context Protocol](https://modelcontextprotocol.io):** add tools from MCP
  servers with `/mcp add`, or under **Settings > Tools**.
- **[Agent Client Protocol](https://agentclientprotocol.com):** use MaaX inside
  editors such as Zed, through `maax acp`.
- **[AGENTS.md](https://agents.md):** MaaX reads the instructions of a project.

## Safety and privacy

- MaaX asks before it changes files, runs commands or opens new sites, and before it
  reads files that usually hold passwords.
- API keys are kept in the credential store of your system. Settings and chats stay
  on your computer. MaaX has no server of its own and collects nothing.
- Your messages, and the files the agent reads, go to the AI service you choose. Free
  plans may use them to improve the service.
- **MaaX is not a sandbox.** What you allow runs with your full permissions.

[SECURITY.md](SECURITY.md) explains the limits, and how to report a problem privately.

## How it is built

| Folder | What is in it |
|---|---|
| [`cli/`](cli) | The agent itself, and the terminal program `maax` |
| [`desktop/`](desktop) | The app, made with [egui](https://github.com/emilk/egui). It starts `maax serve` and talks to it |
| [`browser/`](browser) | The browser that the app shows and agents use, through Chrome or Edge |
| [`documents/`](documents) | Reads and writes documents and pictures, for both programs |
| [`installer/`](installer) | The Windows setup program |
| [`packaging/`](packaging) | Scripts for the macOS and Linux packages |
| [`docs/`](docs) | The website |

All approvals and tools are in `cli/`, so the app and the terminal follow the same
rules.

## Status

MaaX is new: version 0.2.0. Things to know:

- It is developed on Windows. Automatic tests also run on macOS and Linux, but few
  people have used it there yet.
- Answers appear when they are finished, not word by word.
- Computer use on Linux needs X11.

## Contribute

Everyone is welcome, also with a first contribution. Report a bug, suggest an idea,
improve the text or write code. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to
build and test MaaX, and where things are.

## License

[MIT](LICENSE). The IBM Plex fonts are under the
[SIL Open Font License](desktop/assets/fonts/LICENSE.txt).
