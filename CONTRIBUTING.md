# Contribute to MaaX

Thank you for helping. You do not need to be an expert: clear bug reports, better
wording and tests on another system are as useful as code.

## Ways to help

- **Report a bug** or **suggest an idea** with an
  [issue](https://github.com/Hridayansh018/maax-agent/issues/new/choose).
- **Try MaaX on macOS or Linux** and say what works. It gets the least use there.
- **Fix something.** For a small fix, open a pull request directly. For a new feature
  or a large change, open an issue first, so that nobody works for nothing.
- **Security problems** are different: report them privately, as
  [SECURITY.md](SECURITY.md) explains.

Good places to start:

| Idea | Where |
|---|---|
| Add an AI service | The `ALL` list in `cli/src/connectors.rs` |
| Add a color theme | `palette` in `desktop/src/theme.rs` |
| Add an example pipeline | `cli/examples/` |
| Show answers word by word | `cli/src/backend.rs` and `cli/src/serve.rs` (large) |

## Set up

1. Install [Rust](https://rustup.rs) and Git. On Windows, Rust also needs the Visual
   Studio C++ Build Tools, or a full MinGW-w64 GCC on your PATH. On Debian and Ubuntu,
   run `bash packaging/linux-libraries.sh`.
2. Fork the repository on GitHub, then get your copy:

   ```sh
   git clone https://github.com/YOUR-NAME/maax-agent.git
   cd maax-agent
   git switch -c my-change
   ```

3. Build and start the terminal program:

   ```sh
   cd cli
   cargo run
   ```

4. The app uses the installed terminal program, so install that first, from the main
   folder. Repeat the first command when you change `cli`:

   ```sh
   cargo install --path cli --locked
   cd desktop
   cargo run
   ```

To keep your own settings out of your experiments, set `MAAX_HOME` to an empty folder.

## Test

Run these in each folder you changed (`documents`, `cli`, `desktop` or `installer`). GitHub runs
the same checks on Windows, macOS and Linux for every pull request.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests need no API key and send nothing to an AI service. The app's tests use the
`maax` on your PATH, or the one that the variable `MAAX_BIN` points to. The installer
builds only on Windows.

## Where things are

| File | What it does |
|---|---|
| `cli/src/agent.rs` | The loop: ask the model, use tools, repeat |
| `cli/src/tools.rs` | Every tool, and every approval |
| `cli/src/backend.rs` | Talks to AI services and falls back to the next |
| `cli/src/connectors.rs` | The services that need only a key |
| `cli/src/tui/` | The full-screen terminal interface |
| `cli/src/serve.rs` | What the app talks to: one JSON message per line |
| `cli/src/mcp.rs`, `cli/src/acp.rs` | Tools from other programs, and use in editors |
| `cli/src/telegram.rs` | The Telegram bot |
| `desktop/src/view.rs` | The screens of the app |
| `desktop/src/documents.rs` | The Documents page |
| `browser/src/` | `tab.rs` is what agents use, and `live.rs` what the app shows |
| `documents/src/` | One file for each kind of document |

## Rules for code

- **Approvals come first.** Anything that changes, sends or starts something must go
  through `approve` in `tools.rs`. Never add a way around it, and add a test for it.
- **Never put keys in** code, tests, logs, screenshots or error messages.
- Keep changes small and about one thing. Add a test for what you fix or add.
- Think twice about new dependencies, and explain them in the pull request.
- Write text for users in short, plain sentences.
- Code written with AI is fine, if you have read, understood and tested it. Say so in
  the pull request.

## Pull requests

Push your branch, open a pull request, and describe what changed and how you tested
it. Pictures help for visual changes. If a check fails, its log says why, and you can
push more commits to the same branch.

By contributing, you agree that your work is published under the [MIT license](LICENSE).
Please also follow the [code of conduct](CODE_OF_CONDUCT.md).
