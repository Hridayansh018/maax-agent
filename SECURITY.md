# Security

## Report a problem

Please report security problems privately, through **Security > Report a
vulnerability** on the GitHub page, and not as a public issue.

## What MaaX protects

- **Approvals.** Changing files, running commands, opening sites, using MCP tools and
  using the screen ask first. "Always" covers only what it says, for one chat. For
  files it covers the working folder, never files such as `.git`, `.env` or `AGENTS.md`.
- **Reading.** Files outside the working folder, and files that usually hold keys or
  passwords, ask first.
- **Keys** are kept in the system's credential store. Commands and MCP servers that
  the agent starts cannot see them in their environment.
- **Settings** are read only from your own MaaX folder. A project cannot change where
  your keys are sent, which programs start, or what is allowed. Its `AGENTS.md` is
  shown to the model as information from the project.
- **Text on screen.** Control characters are made visible, so that a model cannot
  disguise what you approve. Pasted text never answers a question.
- **The browser** uses a profile of its own, without your sign-ins, and does not type
  passwords.

## What it cannot protect

- MaaX is **not a sandbox**. What you approve runs with your full permissions.
- Models can be tricked by text in files, web pages and tool results. Read what you
  approve, above all after the agent has read something from others.
- What the agent reads is sent to the AI service you chose. With computer use, that is
  everything visible on your screen.
- MCP servers are programs of others. Add only ones you trust.
- `--yes` turns every approval off. Use it only where nothing can be lost.
