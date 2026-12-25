<img src="desktop/assets/logo.svg" width="96" alt="MaaX logo">

# MaaX

An AI agent for your PC, as a desktop app and a terminal program, written in Rust.
It chats, edits files, runs commands, looks at images and videos, and drives video
pipelines. It works with Gemini, OpenRouter, Ollama and any other API that speaks
the OpenAI format, and moves on to the next one when a model fails.

- **Asks first:** changing files and running commands need your approval
- **Your models:** use several APIs, and switch between them in a chat
- **Private by default:** settings and chats stay on your PC, and API keys are kept
  in the system's credential store

## Install on Windows

Download `MaaX-Setup` from the **Releases** page and run it. It installs only for
your account and needs no administrator rights. You can remove MaaX in Windows
under **Settings > Apps**.

Windows may say that it protected your PC, because the installer is not signed.
Choose **More info > Run anyway** if you trust it. `SHA256SUMS.txt` lets you check
the download.

Then open MaaX, go to **Settings** and add an API, for example a free
[Gemini key](https://aistudio.google.com/apikey).

## Install the terminal program elsewhere

With [Rust](https://rustup.rs) installed, on Linux or macOS:

```sh
cargo install --path cli --locked
```

## Learn more

- [The terminal program, agents and pipelines](cli/README.md)
- [The desktop app](desktop/README.md)

## Safety

MaaX sends your messages, and the files the agent reads, to the AI service you
choose. Free services may use them to improve their products. Approved commands run
with your full permissions: MaaX is not a sandbox.

## Build the installer

```sh
cargo build --release --manifest-path cli/Cargo.toml
cargo build --release --manifest-path desktop/Cargo.toml
```

Copy `maax.exe` and `maax-desktop.exe` into one folder, set `MAAX_PROGRAMS` to it,
and run `cargo build --release --manifest-path installer/Cargo.toml`.

To publish a version, set it in all three `Cargo.toml` files, then push a tag such
as `v0.1.0`.

## License

MIT
