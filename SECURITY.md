# Security

## Report a problem

Please report security problems privately, through **Security > Report a
vulnerability** on the GitHub page, and not as a public issue.

## What MaaX protects

- **Approvals.** Changing files, running commands, opening sites, using MCP tools and
  using the screen ask first. "Always" covers only what it says, for one chat. For
  files it covers the working folder, never files such as `.git`, `.env` or `AGENTS.md`.
- **Reading.** Files outside the working folder, and files that usually hold keys or
  passwords, ask first. "Always" covers the folder the file is in, except for files that
  usually hold keys or passwords.
- **Keys** are kept in the system's credential store. Commands and MCP servers that
  the agent starts cannot see them in their environment.
- **Settings** are read only from your own MaaX folder. A project cannot change where
  your keys are sent, which programs start, or what is allowed. Its `AGENTS.md` is
  shown to the model as information from the project.
- **Text on screen.** Control characters are made visible, so that a model cannot
  disguise what you approve. Pasted text never answers a question.
- **The Telegram bot** answers one account: the one that sent the one-time code shown on
  your PC. Others, and groups, get no answer. It asks for approval with buttons, and a
  question that nobody answers within ten minutes means no.
- **Documents** cannot pull in other files unseen. Pictures named in a text are read
  under the same rules as other files, and SVG drawings cannot load files or addresses.
- **Websites.** Each new site asks first. A page that moves to another site is not
  followed without asking.
- **The browser** has a profile of its own, separate from your usual browser. Sites that
  you sign in to on the app's Browser page stay signed in there, and an agent can use
  them after you allow the site. Agents do not fill in password fields. Only programs on
  your PC can reach it. With Playwright, code is shown before it runs.

## What it cannot protect

- MaaX is **not a sandbox**. What you approve runs with your full permissions.
- Models can be tricked by text in files, web pages and tool results. Read what you
  approve, above all after the agent has read something from others.
- What the agent reads is sent to the AI service you chose. With computer use, that is
  everything visible on your screen.
- Telegram can read what you and the bot write to each other. Whoever controls your
  Telegram account can use the bot, so protect that account with two-step verification.
- Documents that MaaX makes hold their text and pictures a second time, so that they can
  be edited again. Pages you remove with MaaX are removed from both.
- MCP servers are programs of others. Add only ones you trust.
- `--yes` turns every approval off. Use it only where nothing can be lost.
