# MaaX Desktop: design

## How it links to the CLI

Each running agent is a `maax serve` process. The app and the CLI exchange JSON
lines over standard input and output, so no network port is opened. Only the CLI
talks to AI providers, runs tools and enforces approvals. The app edits the same
files the CLI reads, and closing the app stops its agents.

## Choices

| Question | Choice |
|---|---|
| Toolkit | egui: all Rust, no web view |
| An agent is | A name, instructions, a folder, an API (or any) and allowed tools |
| After closing the window | Agents stop |
| API keys | The system's credential store |
| History | On this PC only |

## Not done yet

- Changing an agent after creating it (delete and create it again)
- Answers appear when finished, not word by word
- Choosing pipelines from the app; an agent can run them when asked
