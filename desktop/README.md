# MaaX Desktop

A desktop app for the [MaaX](../README.md) command-line agent, written in
Rust with [egui](https://github.com/emilk/egui).

- Chat with AI: ask anything, without choosing a folder. It asks before it opens files
  or runs commands
- Fold the sidebar away with its button or Ctrl+B
- Switch models during a chat, and see how many tokens it uses
- Run several agents at once and see which one needs you
- Approve or refuse each file change and command
- A browser inside the app, which agents can use too: watch them, or take over
- Attach documents and other files: choose or drop them. PDF, Word, PowerPoint and text
  files are read for the model
- Attach images: choose, drop or paste them, if the model can see images
- Create agents with their own instructions, folder, API and tools
- Reopen earlier chats
- Add, edit, pause, reorder and delete APIs, and pick a theme

## Run

Most people should use the installer from the [main page](../README.md). To run it
from the source, install the [CLI](../cli) first, then, from this folder:

```sh
cargo run --release
```

The app looks for `maax` next to itself, then in `~/.cargo/bin`, then on your PATH.

## Test

```sh
cargo test
```

The tests need the CLI. Set `MAAX_BIN` to its path if it is not on your PATH.

## Where things are kept

Everything is in `~/.maax` and shared with the CLI: `config.toml` (APIs),
`agents/`, `sessions/` (history, including what the agent read) and
`desktop.toml` (theme). API keys are in the system's credential store.

## License

MIT
